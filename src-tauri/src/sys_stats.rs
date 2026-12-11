//! 系统监控命令：采集**当前 SSH 连接的目标主机**的 CPU、内存、磁盘使用情况。
//!
//! 监控对象不是运行 Anoterm 的本机，而是用户远程连接的主机：每次轮询都会在
//! 该会话上打开一个独立的 exec 通道，执行一段只读的 POSIX shell 采样脚本，
//! 再把输出解析成前端需要的结构。独立通道不会干扰用户的终端会话。
//!
//! 采样脚本优先读取 Linux 的 `/proc`，在 macOS / BSD 上退回 `sysctl` 与
//! `vm_stat`；磁盘统一使用 POSIX 的 `df -kP`。

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use russh::ChannelMsg;
use serde::Serialize;
use tauri::State;

use crate::ssh::{SshManager, SshSession};

/// 单次远端采样允许的最长时间（含打开通道、执行命令与读取输出）。
const SAMPLE_TIMEOUT: Duration = Duration::from_secs(8);
/// 采样输出上限，避免异常主机的输出拖垮内存。
const MAX_OUTPUT: usize = 256 * 1024;
/// 两次 CPU 采样的最大间隔：超过后按首次采样处理（避免标签长时间后台后
/// 用跨越数小时的累计差值算出一个没有意义的“平均使用率”）。
const MAX_SAMPLE_GAP: Duration = Duration::from_secs(6);
/// 面板最多展示的磁盘分区数（按容量从大到小，根分区优先）。
const MAX_DISKS: usize = 6;

const MARKER_CPU: &str = "__ANOTERM_CPU__";
const MARKER_MEM: &str = "__ANOTERM_MEM__";
const MARKER_DF: &str = "__ANOTERM_DF__";

/// 远端采样脚本。
///
/// 整体包在 `sh -c '...'` 中，避免用户登录 shell 不是 POSIX shell 时语法不兼容；
/// 脚本内不出现单引号，因此可以安全地放进单引号参数。
const SAMPLE_COMMAND: &str = r#"sh -c 'export LC_ALL=C
echo __ANOTERM_CPU__
if [ -r /proc/stat ]; then
  head -n 1 /proc/stat
else
  sysctl -n kern.cp_time 2>/dev/null
fi
echo __ANOTERM_MEM__
if [ -r /proc/meminfo ]; then
  grep -E "^(MemTotal|MemAvailable|MemFree|Buffers|Cached|SReclaimable|Shmem):" /proc/meminfo
else
  sysctl -n hw.memsize 2>/dev/null
  vm_stat 2>/dev/null
fi
echo __ANOTERM_DF__
df -kP 2>/dev/null
'"#;

/// 全局监控采样状态：以 `conn_id` 为键保存上一次的 CPU 累计计数。
///
/// CPU 使用率依赖两次采样之间的差值，必须跨调用累积；不同连接互不影响。
#[derive(Default)]
pub struct SysMonitor {
    samples: Mutex<HashMap<String, CpuSample>>,
}

impl SysMonitor {
    /// 会话结束时清理该连接的采样记录。
    pub(crate) fn forget(&self, conn_id: &str) {
        if let Ok(mut map) = self.samples.lock() {
            map.remove(conn_id);
        }
    }
}

/// CPU 累计计数（total = 所有时间片之和，idle = 空闲时间片）。
#[derive(Clone, Copy)]
struct CpuTimes {
    total: u64,
    idle: u64,
}

/// 一次已采集的 CPU 计数及采样时间。
#[derive(Clone, Copy)]
struct CpuSample {
    times: CpuTimes,
    at: Instant,
}

/// 前端展示的统计快照（camelCase 与 types.ts 对齐）。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemStats {
    /// 整体 CPU 使用率（0-100，保留 1 位小数）。
    /// 首次采样或远端系统不支持时为 `None`（前端显示占位符）。
    pub cpu: Option<f32>,
    /// 内存总量（字节）
    pub memory_total: u64,
    /// 已用内存（字节）
    pub memory_used: u64,
    /// 各磁盘分区使用情况
    pub disks: Vec<DiskStats>,
}

/// 单个磁盘分区的使用情况。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskStats {
    /// 短名称（挂载点最后一段，根分区为 "/"）
    pub name: String,
    /// 挂载点（完整路径，作为悬浮提示）
    pub mount: String,
    pub total: u64,
    pub used: u64,
}

/// 解析后的远端采样结果；部分字段缺失时保留 `None` / 0。
#[derive(Default)]
struct RemoteSample {
    cpu: Option<CpuTimes>,
    memory_total: u64,
    memory_used: u64,
    disks: Vec<DiskStats>,
}

/// 采集一次远端系统使用情况。
#[tauri::command]
pub async fn system_stats(
    state: State<'_, SshManager>,
    monitor: State<'_, SysMonitor>,
    conn_id: String,
) -> Result<SystemStats, String> {
    let session = {
        let map = state.0.lock().map_err(|e| e.to_string())?;
        map.get(&conn_id)
            .map(|connection| connection.session.clone())
    };
    let Some(session) = session else {
        monitor.forget(&conn_id);
        return Err("会话不存在或已断开，无法采集远端系统信息".to_string());
    };

    let (stdout, stderr) = {
        let session = session.lock().await;
        tokio::time::timeout(SAMPLE_TIMEOUT, sample_remote(&session))
            .await
            .map_err(|_| "采集远端系统信息超时".to_string())??
    };

    let sample = parse_sample(&stdout);
    if sample.cpu.is_none() && sample.memory_total == 0 && sample.disks.is_empty() {
        let detail = stderr.trim();
        return Err(if detail.is_empty() {
            "远端未返回可识别的系统信息（目前支持 Linux / macOS）".to_string()
        } else {
            format!("远端采样失败：{detail}")
        });
    }

    let cpu = sample.cpu.and_then(|current| {
        let mut samples = monitor.samples.lock().ok()?;
        let now = Instant::now();
        let previous = usable_previous(samples.get(&conn_id).copied(), now);
        samples.insert(
            conn_id.clone(),
            CpuSample {
                times: current,
                at: now,
            },
        );
        cpu_percent(previous, current)
    });

    Ok(SystemStats {
        cpu,
        memory_total: sample.memory_total,
        memory_used: sample.memory_used.min(sample.memory_total),
        disks: sample.disks,
    })
}

/// 在会话上打开一个独立通道并执行采样脚本，返回 (stdout, stderr)。
async fn sample_remote(session: &SshSession) -> Result<(String, String), String> {
    let mut channel = session
        .channel_open_session()
        .await
        .map_err(|e| format!("打开监控通道失败: {e}"))?;
    channel
        .exec(true, SAMPLE_COMMAND)
        .await
        .map_err(|e| format!("执行监控命令失败: {e}"))?;

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut exit_status = None;
    while let Some(msg) = channel.wait().await {
        match msg {
            ChannelMsg::Data { data } => {
                if stdout.len() + data.len() > MAX_OUTPUT {
                    return Err("远端采样输出过大".to_string());
                }
                stdout.extend_from_slice(&data);
            }
            // 仅保留 stderr 用于错误提示，不参与解析（登录横幅不会污染数据）
            ChannelMsg::ExtendedData { data, .. } => {
                if stderr.len() + data.len() <= MAX_OUTPUT {
                    stderr.extend_from_slice(&data);
                }
            }
            ChannelMsg::ExitStatus { exit_status: code } => exit_status = Some(code),
            ChannelMsg::Close => break,
            _ => {}
        }
    }

    if let Some(code) = exit_status {
        if code != 0 {
            let detail = String::from_utf8_lossy(&stderr).trim().to_string();
            return Err(if detail.is_empty() {
                format!("远端监控命令退出码 {code}")
            } else {
                format!("远端监控命令执行失败（退出码 {code}）：{detail}")
            });
        }
    }

    Ok((
        String::from_utf8_lossy(&stdout).into_owned(),
        String::from_utf8_lossy(&stderr).into_owned(),
    ))
}

/// 按标记把输出拆成 CPU / 内存 / 磁盘三段并解析。
fn parse_sample(raw: &str) -> RemoteSample {
    #[derive(Clone, Copy, PartialEq)]
    enum Section {
        None,
        Cpu,
        Mem,
        Df,
    }

    let mut section = Section::None;
    let mut cpu_lines: Vec<&str> = Vec::new();
    let mut mem_lines: Vec<&str> = Vec::new();
    let mut df_lines: Vec<&str> = Vec::new();

    for line in raw.lines() {
        let line = line.trim_end();
        match line.trim() {
            MARKER_CPU => {
                section = Section::Cpu;
                continue;
            }
            MARKER_MEM => {
                section = Section::Mem;
                continue;
            }
            MARKER_DF => {
                section = Section::Df;
                continue;
            }
            _ => {}
        }
        match section {
            Section::Cpu => cpu_lines.push(line),
            Section::Mem => mem_lines.push(line),
            Section::Df => df_lines.push(line),
            Section::None => {}
        }
    }

    let mut sample = RemoteSample::default();
    if let Some(line) = cpu_lines.iter().find(|line| !line.trim().is_empty()) {
        sample.cpu = parse_cpu_times(line);
    }
    if let Some((total, used)) = parse_memory(&mem_lines) {
        sample.memory_total = total;
        sample.memory_used = used.min(total);
    }
    sample.disks = parse_disks(&df_lines);
    sample
}

/// 解析 CPU 累计计数。
///
/// - Linux `/proc/stat`：`cpu user nice system idle iowait irq softirq steal ...`
///   （guest 已包含在 user 中，不再重复累加；idle 取 idle + iowait）
/// - macOS / BSD `kern.cp_time`：`user nice sys [intr] idle`
fn parse_cpu_times(line: &str) -> Option<CpuTimes> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let (numbers, idle_index) = if fields.first() == Some(&"cpu") {
        // Linux：第 3、4 个数字分别是 idle 与 iowait
        (
            fields
                .iter()
                .skip(1)
                .take(8)
                .filter_map(|value| value.parse::<u64>().ok())
                .collect::<Vec<_>>(),
            (3, 4),
        )
    } else {
        // BSD：最后一个数字是 idle
        (
            fields
                .iter()
                .filter_map(|value| value.parse::<u64>().ok())
                .collect::<Vec<_>>(),
            (usize::MAX, usize::MAX),
        )
    };

    if numbers.len() < 4 {
        return None;
    }
    let total = numbers.iter().sum::<u64>();
    let idle = if idle_index.0 == usize::MAX {
        *numbers.last()?
    } else {
        numbers.get(idle_index.0).copied().unwrap_or(0)
            + numbers.get(idle_index.1).copied().unwrap_or(0)
    };
    Some(CpuTimes {
        total,
        idle: idle.min(total),
    })
}

/// 两次 CPU 计数之间的使用率；首次采样（无上一次记录）返回 `None`。
fn cpu_percent(previous: Option<CpuTimes>, current: CpuTimes) -> Option<f32> {
    let previous = previous?;
    let total = current.total.saturating_sub(previous.total);
    if total == 0 {
        return None;
    }
    let idle = current.idle.saturating_sub(previous.idle).min(total);
    let busy = total - idle;
    Some(((busy as f64 * 1000.0 / total as f64).round() / 10.0) as f32)
}

/// 只看足够新的上一次采样：标签长时间处于后台后，第一次采样应重新开始。
fn usable_previous(previous: Option<CpuSample>, now: Instant) -> Option<CpuTimes> {
    let previous = previous?;
    (now.duration_since(previous.at) <= MAX_SAMPLE_GAP).then_some(previous.times)
}

/// 解析内存信息，返回 (总量, 已用)，单位字节。
fn parse_memory(lines: &[&str]) -> Option<(u64, u64)> {
    if lines
        .iter()
        .any(|line| line.trim_start().starts_with("MemTotal:"))
    {
        parse_meminfo(lines)
    } else {
        parse_vm_stat(lines)
    }
}

/// Linux `/proc/meminfo`：优先用 MemAvailable，旧内核退回
/// `MemFree + Buffers + Cached + SReclaimable - Shmem`。
fn parse_meminfo(lines: &[&str]) -> Option<(u64, u64)> {
    let mut values: HashMap<&str, u64> = HashMap::new();
    for line in lines {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(raw) = rest.split_whitespace().next() else {
            continue;
        };
        if let Ok(kb) = raw.parse::<u64>() {
            values.insert(key.trim(), kb);
        }
    }

    let total_kb = *values.get("MemTotal")?;
    if total_kb == 0 {
        return None;
    }
    let available_kb = match values.get("MemAvailable") {
        Some(available) => *available,
        None => values
            .get("MemFree")
            .copied()
            .unwrap_or(0)
            .saturating_add(values.get("Buffers").copied().unwrap_or(0))
            .saturating_add(values.get("Cached").copied().unwrap_or(0))
            .saturating_add(values.get("SReclaimable").copied().unwrap_or(0))
            .saturating_sub(values.get("Shmem").copied().unwrap_or(0)),
    }
    .min(total_kb);
    Some((
        total_kb.saturating_mul(1024),
        total_kb.saturating_sub(available_kb).saturating_mul(1024),
    ))
}

/// macOS `vm_stat`：总量来自 `hw.memsize`，已用 ≈
/// `Pages active + Pages wired down + Pages occupied by compressor`。
/// 缺少这些计数时退回“总量 - (free + inactive)”。
fn parse_vm_stat(lines: &[&str]) -> Option<(u64, u64)> {
    let mut total: Option<u64> = None;
    let mut page_size: Option<u64> = None;
    let mut pages: HashMap<String, u64> = HashMap::new();

    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(position) = trimmed.find("page size of ") {
            let rest = &trimmed[position + "page size of ".len()..];
            if let Some(size) = rest
                .split_whitespace()
                .next()
                .and_then(|value| value.parse::<u64>().ok())
            {
                page_size = Some(size);
            }
            continue;
        }
        if let Some((label, rest)) = trimmed.split_once(':') {
            let value = rest.trim().trim_end_matches('.').replace(',', "");
            if let Ok(count) = value.parse::<u64>() {
                pages.insert(label.trim().to_string(), count);
            }
        } else if let Ok(bytes) = trimmed.parse::<u64>() {
            // sysctl -n hw.memsize
            if total.is_none_or(|current| bytes > current) {
                total = Some(bytes);
            }
        }
    }

    let total = total?;
    let page_size = page_size?;
    let page_count = |label: &str| pages.get(label).copied().unwrap_or(0);

    let mut used = page_count("Pages active")
        .saturating_add(page_count("Pages wired down"))
        .saturating_add(page_count("Pages occupied by compressor"))
        .saturating_add(page_count("Pages stored in compressor"))
        .saturating_mul(page_size);
    if used == 0 {
        let free = page_count("Pages free").saturating_add(page_count("Pages inactive"));
        used = total.saturating_sub(free.saturating_mul(page_size));
    }
    Some((total, used.min(total)))
}

/// 解析 `df -kP` 输出，单位从 KiB 换算为字节。
fn parse_disks(lines: &[&str]) -> Vec<DiskStats> {
    let mut disks: Vec<DiskStats> = Vec::new();
    let mut seen_mounts: HashSet<String> = HashSet::new();
    // 同一文件系统可能被挂载到多个路径（bind mount、btrfs 子卷等），
    // 按“设备 + 总量 + 已用”去重，避免面板中出现多条相同的磁盘。
    let mut seen_filesystems: HashSet<(String, u64, u64)> = HashSet::new();

    for line in lines {
        let fields: Vec<&str> = line.split_whitespace().collect();
        // Filesystem 1024-blocks Used Available Capacity Mounted on
        if fields.len() < 6 {
            continue;
        }
        let Ok(total_kb) = fields[1].parse::<u64>() else {
            continue;
        };
        let Ok(used_kb) = fields[2].parse::<u64>() else {
            continue;
        };
        let used_kb = used_kb.min(total_kb);
        let mount = fields[5..].join(" ");
        if total_kb == 0
            || !keep_disk(fields[0], &mount)
            || !seen_mounts.insert(mount.clone())
            || !seen_filesystems.insert((fields[0].to_string(), total_kb, used_kb))
        {
            continue;
        }
        disks.push(DiskStats {
            name: disk_name(&mount),
            mount,
            total: total_kb.saturating_mul(1024),
            used: used_kb.saturating_mul(1024),
        });
    }

    // 根分区优先，其余按容量从大到小，限制面板中的分区数量
    disks.sort_by(|a, b| {
        let a_root = a.mount == "/";
        let b_root = b.mount == "/";
        b_root
            .cmp(&a_root)
            .then_with(|| b.total.cmp(&a.total))
            .then_with(|| a.mount.cmp(&b.mount))
    });
    disks.truncate(MAX_DISKS);
    disks
}

/// 过滤伪文件系统（proc/sys/tmpfs 等）、容器运行时内部挂载与重复挂载点。
fn keep_disk(device: &str, mount: &str) -> bool {
    if mount == "/" {
        return true;
    }
    const SKIP_MOUNTS: [&str; 12] = [
        "/dev",
        "/proc",
        "/sys",
        "/run",
        "/snap",
        "/boot/efi",
        // 容器 / WSL 中由宿主机绑定挂载进来的文件，并非独立磁盘空间
        "/etc/hosts",
        "/etc/hostname",
        "/etc/resolv.conf",
        // 容器运行时内部存储（overlay rootfs、bind mount 等）
        "/var/lib/docker",
        "/var/lib/containerd",
        "/var/lib/containers",
    ];
    if SKIP_MOUNTS
        .iter()
        .any(|root| mount == *root || mount.starts_with(&format!("{root}/")))
    {
        return false;
    }
    // overlay 只有作为根分区时才是独立磁盘；挂载到子目录的都是容器 rootfs 内部视图，
    // 容量与宿主根分区相同，展示出来就是重复条目。
    if device == "overlay" {
        return false;
    }
    const PSEUDO_DEVICES: [&str; 12] = [
        "tmpfs", "devtmpfs", "devfs", "udev", "shm", "none", "proc", "sysfs", "cgroup", "cgroup2",
        "ramfs", "map",
    ];
    !PSEUDO_DEVICES
        .iter()
        .any(|name| device == *name || device.starts_with(&format!("{name}/")))
}

/// 面板中的短名称：根分区显示 "/"，其余取挂载点最后一段。
fn disk_name(mount: &str) -> String {
    if mount == "/" {
        return "/".to_string();
    }
    let trimmed = mount.trim_end_matches('/');
    trimmed
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(trimmed)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINUX_SAMPLE: &str = r#"__ANOTERM_CPU__
cpu  4705 0 1234 123456 789 12 34 0 0 0
__ANOTERM_MEM__
MemTotal:       16316320 kB
MemFree:         1000000 kB
MemAvailable:    8000000 kB
Buffers:          200000 kB
Cached:          4000000 kB
__ANOTERM_DF__
Filesystem     1024-blocks     Used Available Capacity Mounted on
/dev/sda1         102400000 20480000  81920000      20% /
tmpfs               8192000        0   8192000       0% /dev/shm
/dev/sdb1          51200000 10240000  40960000      20% /data
"#;

    #[test]
    fn parses_linux_sample() {
        let sample = parse_sample(LINUX_SAMPLE);
        let cpu = sample.cpu.expect("cpu times");
        assert_eq!(cpu.total, 4705 + 1234 + 123456 + 789 + 12 + 34);
        assert_eq!(cpu.idle, 123456 + 789);
        assert_eq!(sample.memory_total, 16_316_320 * 1024);
        assert_eq!(sample.memory_used, (16_316_320 - 8_000_000) * 1024);
        assert_eq!(sample.disks.len(), 2);
        assert_eq!(sample.disks[0].mount, "/");
        assert_eq!(sample.disks[0].name, "/");
        assert_eq!(sample.disks[0].used, 20_480_000 * 1024);
        assert_eq!(sample.disks[1].mount, "/data");
        assert_eq!(sample.disks[1].name, "data");
    }

    #[test]
    fn computes_cpu_percent_from_delta() {
        let previous = CpuTimes {
            total: 1000,
            idle: 600,
        };
        let current = CpuTimes {
            total: 1200,
            idle: 700,
        };
        assert_eq!(cpu_percent(Some(previous), current), Some(50.0));
        assert_eq!(cpu_percent(None, current), None);
        // 计数器不动（采样间隔过短）时不返回虚假的 0%
        assert_eq!(cpu_percent(Some(current), current), None);
    }

    #[test]
    fn rounds_cpu_percent_to_one_decimal() {
        let previous = CpuTimes { total: 0, idle: 0 };
        let current = CpuTimes { total: 3, idle: 2 };
        assert_eq!(cpu_percent(Some(previous), current), Some(33.3));
    }

    #[test]
    fn ignores_stale_cpu_samples() {
        let now = Instant::now();
        let times = CpuTimes {
            total: 100,
            idle: 50,
        };
        let fresh = CpuSample {
            times,
            at: now - Duration::from_secs(2),
        };
        assert!(usable_previous(Some(fresh), now).is_some());

        let stale = CpuSample {
            times,
            at: now - Duration::from_secs(60),
        };
        assert!(usable_previous(Some(stale), now).is_none());
        assert!(usable_previous(None, now).is_none());
    }

    #[test]
    fn parses_macos_sample() {
        let raw = r#"__ANOTERM_CPU__
108787 0 78360 0 1503656
__ANOTERM_MEM__
17179869184
Mach Virtual Memory Statistics: (page size of 16384 bytes)
Pages free:                              12345.
Pages active:                           100000.
Pages inactive:                          50000.
Pages speculative:                        2000.
Pages wired down:                        30000.
Pages occupied by compressor:            10000.
__ANOTERM_DF__
/dev/disk1s1      976490576 200000000 700000000 23% /
devfs                   100        100         0 100% /dev
map auto_home             0          0         0 100% /System/Volumes/Data/home
"#;
        let sample = parse_sample(raw);
        let cpu = sample.cpu.expect("cpu times");
        assert_eq!(cpu.total, 108787 + 78360 + 1503656);
        assert_eq!(cpu.idle, 1503656);
        assert_eq!(sample.memory_total, 17_179_869_184);
        assert_eq!(sample.memory_used, (100000 + 30000 + 10000) * 16384);
        assert_eq!(sample.disks.len(), 1);
        assert_eq!(sample.disks[0].mount, "/");
    }

    #[test]
    fn falls_back_to_free_and_inactive_pages() {
        let raw = r#"__ANOTERM_MEM__
8589934592
Mach Virtual Memory Statistics: (page size of 4096 bytes)
Pages free:                             1000.
Pages inactive:                          500.
"#;
        let sample = parse_sample(raw);
        assert_eq!(sample.memory_total, 8_589_934_592);
        assert_eq!(sample.memory_used, 8_589_934_592 - 1500 * 4096);
    }

    #[test]
    fn filters_pseudo_and_duplicate_disks() {
        let lines = [
            "Filesystem     1024-blocks Used Available Capacity Mounted on",
            "overlay          102400000 20480000  81920000      20% /",
            "overlay          102400000 20480000  81920000      20% /",
            "/dev/sda1          1024000   102400    921600      10% /boot",
            "/dev/sda2        976490576 200000000 700000000      23% /boot/efi",
            "tmpfs               8192000        0   8192000       0% /run",
            "map auto_home             0        0         0     100% /home",
            "server:/nfs       51200000 10240000  40960000      20% /mnt/share",
        ];
        let disks = parse_disks(&lines);
        let mounts: Vec<&str> = disks.iter().map(|disk| disk.mount.as_str()).collect();
        assert_eq!(mounts, ["/", "/mnt/share", "/boot"]);
        assert_eq!(disk_name("/mnt/share"), "share");
    }

    #[test]
    fn dedupes_same_filesystem_mounted_at_multiple_paths() {
        let lines = [
            "Filesystem     1024-blocks Used Available Capacity Mounted on",
            "overlay          102400000 20480000  81920000      20% /",
            "/dev/sdb1         51200000 10240000  40960000      20% /data",
            "/dev/sdb1         51200000 10240000  40960000      20% /mnt/backup",
            "/dev/sda2        976490576 200000000 700000000      23% /etc/hosts",
            "/dev/sda2        976490576 200000000 700000000      23% /etc/hostname",
            "server:/nfs       51200000 30720000  20480000      60% /mnt/nfs",
        ];
        let disks = parse_disks(&lines);
        let mounts: Vec<&str> = disks.iter().map(|disk| disk.mount.as_str()).collect();
        assert_eq!(mounts, ["/", "/data", "/mnt/nfs"]);
    }

    #[test]
    fn filters_container_overlay_rootfs_mounts() {
        let lines = [
            "Filesystem     1024-blocks    Used Available Capacity Mounted on",
            "tmpfs               198212   40108    158104      21% /run",
            "/dev/vda2         41168220 8146484  31223044      21% /",
            "tmpfs               991052      24    991028       1% /dev/shm",
            "tmpfs                 5120       0      5120       0% /run/lock",
            "overlay           41168220 8146484  31223044      21% /var/lib/docker/rootfs/overlayfs/913998cd214c",
            "overlay           41168220 8146484  31223044      21% /var/lib/docker/rootfs/overlayfs/eeb8955467e2",
            "overlay           41168220 8146484  31223044      21% /var/lib/docker/rootfs/overlayfs/ab3fd9b31dd1",
            "tmpfs               198208      12    198196       1% /run/user/0",
        ];
        let disks = parse_disks(&lines);
        let mounts: Vec<&str> = disks.iter().map(|disk| disk.mount.as_str()).collect();
        assert_eq!(mounts, ["/"]);
    }
}
