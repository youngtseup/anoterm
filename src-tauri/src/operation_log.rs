//! 操作日志：按天写入本地 `.log` 文件，保留最近 7 天。
//!
//! 每条日志由可读前缀和 JSON 负载组成，既便于直接查看，也便于界面解析筛选。
//! 日志只记录操作元数据，不记录密码、私钥内容或终端输入。

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use chrono::{Days, Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};

/// 日志保留天数（含当天）。
const RETENTION_DAYS: i64 = 7;
const LOG_PREFIX: &str = "anoterm-";
const LOG_SUFFIX: &str = ".log";
const MAX_PAGE_SIZE: u32 = 500;

/// 单条操作日志。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationLogItem {
    /// Unix 毫秒时间戳
    pub ts: i64,
    pub level: String,
    pub category: String,
    pub action: String,
    pub target: String,
    pub detail: String,
    pub result: String,
    pub error: String,
    #[serde(default)]
    pub duration_ms: Option<u64>,
}

/// 日志筛选条件。空字符串表示不过滤。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogFilter {
    #[serde(default)]
    pub keyword: String,
    #[serde(default)]
    pub level: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub since: Option<i64>,
    #[serde(default)]
    pub until: Option<i64>,
}

/// 分页结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogPage {
    pub items: Vec<OperationLogItem>,
    pub total: u64,
}

/// 待写入的日志草稿；由调用方补充操作上下文。
#[derive(Debug, Clone)]
pub struct OperationLogDraft {
    level: &'static str,
    category: &'static str,
    action: &'static str,
    target: String,
    detail: String,
    result: &'static str,
    error: String,
    duration_ms: Option<u64>,
}

impl OperationLogDraft {
    pub fn info(category: &'static str, action: &'static str) -> Self {
        Self::new("info", "success", category, action)
    }

    pub fn warn(category: &'static str, action: &'static str) -> Self {
        Self::new("warn", "success", category, action)
    }

    pub fn error(category: &'static str, action: &'static str) -> Self {
        Self::new("error", "failure", category, action)
    }

    fn new(
        level: &'static str,
        result: &'static str,
        category: &'static str,
        action: &'static str,
    ) -> Self {
        Self {
            level,
            category,
            action,
            target: String::new(),
            detail: String::new(),
            result,
            error: String::new(),
            duration_ms: None,
        }
    }

    pub fn with_target(mut self, target: impl Into<String>) -> Self {
        self.target = target.into();
        self
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }

    pub fn with_result(mut self, result: &'static str) -> Self {
        self.result = result;
        self
    }

    pub fn with_error(mut self, error: impl Into<String>) -> Self {
        self.error = error.into();
        self
    }

    pub fn with_duration(mut self, duration: Duration) -> Self {
        self.duration_ms = Some(duration.as_millis().min(u64::MAX as u128) as u64);
        self
    }
}

struct LoggerState {
    dir: PathBuf,
    file: Option<File>,
    current_date: Option<NaiveDate>,
    error: Option<String>,
}

/// 全局日志记录器（Tauri managed state）。
pub struct OperationLogger {
    inner: Mutex<LoggerState>,
}

impl OperationLogger {
    /// 创建日志目录并清理过期文件。初始化失败不会阻止应用启动。
    pub fn new(dir: PathBuf) -> Self {
        let init_error = if dir.as_os_str().is_empty() {
            Some("无法确定日志目录".to_string())
        } else {
            match fs::create_dir_all(&dir) {
                Ok(()) => {
                    harden_dir(&dir);
                    None
                }
                Err(e) => Some(format!("无法创建日志目录: {e}")),
            }
        };

        let logger = Self {
            inner: Mutex::new(LoggerState {
                dir,
                file: None,
                current_date: None,
                error: init_error,
            }),
        };

        if let Ok(state) = logger.inner.lock() {
            if state.error.is_none() {
                let _ = prune_logs(&state.dir, Local::now().date_naive());
            }
        }
        logger
    }

    /// 写入一条日志。失败时静默忽略，不影响业务操作。
    pub fn log(&self, draft: OperationLogDraft) {
        let now = Local::now();
        let date = now.date_naive();
        let level = draft.level.to_ascii_uppercase();
        let category = draft.category;
        let item = OperationLogItem {
            ts: now.timestamp_millis(),
            level: draft.level.to_string(),
            category: draft.category.to_string(),
            action: draft.action.to_string(),
            target: draft.target,
            detail: draft.detail,
            result: draft.result.to_string(),
            error: draft.error,
            duration_ms: draft.duration_ms,
        };
        let Ok(payload) = serde_json::to_string(&item) else {
            return;
        };
        let line = format!(
            "{} [{level}] [{category}] {payload}\n",
            now.format("%Y-%m-%d %H:%M:%S%.3f")
        );

        let Ok(mut state) = self.inner.lock() else {
            return;
        };
        if state.error.is_some() {
            return;
        }

        // 跨天时关闭旧文件、清理过期日志并打开新文件
        if state.current_date != Some(date) {
            state.file = None;
            let _ = prune_logs(&state.dir, date);
            state.current_date = Some(date);
        }
        if state.file.is_none() {
            match open_log_file(&state.dir.join(log_file_name(date))) {
                Ok(file) => state.file = Some(file),
                Err(_) => return,
            }
        }

        if let Some(file) = state.file.as_mut() {
            if file
                .write_all(line.as_bytes())
                .and_then(|_| file.flush())
                .is_err()
            {
                // 下次写入时重新打开文件
                state.file = None;
            }
        }
    }

    /// 读取筛选后的日志分页。
    pub fn list(&self, filter: &LogFilter, limit: u32, offset: u32) -> Result<LogPage, String> {
        let state = self.inner.lock().map_err(|e| e.to_string())?;
        if let Some(error) = &state.error {
            return Err(error.clone());
        }
        let mut items = read_matching(&state.dir, filter)?;
        let total = items.len() as u64;
        let limit = limit.clamp(1, MAX_PAGE_SIZE) as usize;
        let offset = offset as usize;
        items = items.into_iter().skip(offset).take(limit).collect();
        Ok(LogPage { items, total })
    }

    /// 按筛选条件导出可读的 `.log` 文件，返回导出的日志条数。
    pub fn export(&self, path: &Path, filter: &LogFilter) -> Result<usize, String> {
        let items = {
            let state = self.inner.lock().map_err(|e| e.to_string())?;
            if let Some(error) = &state.error {
                return Err(error.clone());
            }
            // 禁止导出到日志目录内部，避免覆盖正在写入的日志文件
            if let (Ok(log_dir), Some(parent)) = (fs::canonicalize(&state.dir), path.parent()) {
                if fs::canonicalize(parent).ok().as_deref() == Some(log_dir.as_path()) {
                    return Err("导出路径不能位于日志目录内".to_string());
                }
            }
            read_matching(&state.dir, filter)?
        };

        let now = Local::now();
        let mut out = String::new();
        out.push('\u{feff}');
        out.push_str("Anoterm 操作日志\n");
        out.push_str(&format!("导出时间：{}\n", now.format("%Y-%m-%d %H:%M:%S")));
        out.push_str(&format!(
            "应用版本：{} · {} {}\n",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
        out.push_str(&format!("筛选条件：{}\n", filter_summary(filter)));
        out.push_str(&format!("记录数量：{}\n", items.len()));
        out.push('\n');

        for item in &items {
            write_export_item(&mut out, item);
        }

        fs::write(path, out.as_bytes()).map_err(|e| format!("写入日志文件失败: {e}"))?;
        Ok(items.len())
    }

    /// 清空全部日志文件（含当前正在写入的文件）。
    pub fn clear(&self) -> Result<usize, String> {
        let mut state = self.inner.lock().map_err(|e| e.to_string())?;
        if let Some(error) = &state.error {
            return Err(error.clone());
        }
        state.file = None;
        state.current_date = None;

        let mut removed = 0;
        let entries = fs::read_dir(&state.dir).map_err(|e| format!("读取日志目录失败: {e}"))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("读取日志目录失败: {e}"))?;
            let path = entry.path();
            if log_file_date(&path).is_none() {
                continue;
            }
            fs::remove_file(&path).map_err(|e| format!("删除日志文件失败: {e}"))?;
            removed += 1;
        }
        Ok(removed)
    }
}

fn log_file_name(date: NaiveDate) -> String {
    format!("{LOG_PREFIX}{}{LOG_SUFFIX}", date.format("%Y-%m-%d"))
}

fn log_file_date(path: &Path) -> Option<NaiveDate> {
    let name = path.file_name()?.to_str()?;
    let date = name.strip_prefix(LOG_PREFIX)?.strip_suffix(LOG_SUFFIX)?;
    NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()
}

fn open_log_file(path: &Path) -> Result<File, String> {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("打开日志文件失败: {e}"))?;
    harden_file(path);
    Ok(file)
}

/// 删除保留期之外的日志文件。
fn prune_logs(dir: &Path, today: NaiveDate) -> Result<usize, String> {
    let cutoff = today
        .checked_sub_days(Days::new((RETENTION_DAYS - 1) as u64))
        .unwrap_or(today);
    let mut removed = 0;
    let entries = fs::read_dir(dir).map_err(|e| format!("读取日志目录失败: {e}"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(date) = log_file_date(&path) else {
            continue;
        };
        if date < cutoff && fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

fn read_matching(dir: &Path, filter: &LogFilter) -> Result<Vec<OperationLogItem>, String> {
    let mut files: Vec<(NaiveDate, PathBuf)> = Vec::new();
    let entries = fs::read_dir(dir).map_err(|e| format!("读取日志目录失败: {e}"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(date) = log_file_date(&path) {
            files.push((date, path));
        }
    }
    files.sort_by_key(|(date, _)| std::cmp::Reverse(*date));

    let mut items = Vec::new();
    for (_, path) in files {
        let Ok(file) = File::open(&path) else {
            continue;
        };
        for line in BufReader::new(file).lines() {
            let Ok(line) = line else {
                continue;
            };
            let Some(item) = parse_line(&line) else {
                continue;
            };
            if matches_filter(&item, filter) {
                items.push(item);
            }
        }
    }
    // 稳定排序：同一毫秒内的记录保持文件中的先后顺序
    items.sort_by_key(|item| std::cmp::Reverse(item.ts));
    Ok(items)
}

fn parse_line(line: &str) -> Option<OperationLogItem> {
    let payload = line.splitn(5, ' ').nth(4)?.trim();
    serde_json::from_str(payload).ok()
}

fn matches_filter(item: &OperationLogItem, filter: &LogFilter) -> bool {
    if !filter.level.is_empty() && !filter.level.eq_ignore_ascii_case(&item.level) {
        return false;
    }
    if !filter.category.is_empty() && filter.category != item.category {
        return false;
    }
    if let Some(since) = filter.since {
        if item.ts < since {
            return false;
        }
    }
    if let Some(until) = filter.until {
        if item.ts > until {
            return false;
        }
    }
    let keyword = filter.keyword.trim().to_lowercase();
    if !keyword.is_empty() {
        let haystacks = [&item.target, &item.detail, &item.action, &item.error];
        if !haystacks
            .iter()
            .any(|value| value.to_lowercase().contains(&keyword))
        {
            return false;
        }
    }
    true
}

fn filter_summary(filter: &LogFilter) -> String {
    let level = if filter.level.is_empty() {
        "全部".to_string()
    } else {
        level_label(&filter.level)
    };
    let category = if filter.category.is_empty() {
        "全部".to_string()
    } else {
        category_label(&filter.category)
    };
    let keyword = if filter.keyword.trim().is_empty() {
        "无".to_string()
    } else {
        filter.keyword.trim().to_string()
    };
    let range = match (filter.since, filter.until) {
        (Some(since), Some(until)) => {
            format!("{} ~ {}", format_ts(since), format_ts(until))
        }
        (Some(since), None) => format!("{} 之后", format_ts(since)),
        (None, Some(until)) => format!("{} 之前", format_ts(until)),
        (None, None) => "全部".to_string(),
    };
    format!("级别={level}；类型={category}；关键词={keyword}；时间={range}")
}

fn write_export_item(out: &mut String, item: &OperationLogItem) {
    out.push_str(&format!(
        "[{}] [{}] [{}] {}\n",
        format_ts(item.ts),
        item.level.to_ascii_uppercase(),
        category_label(&item.category),
        item.action
    ));
    if !item.target.is_empty() {
        out.push_str(&format!("  对象：{}\n", item.target));
    }
    if !item.result.is_empty() {
        out.push_str(&format!("  结果：{}\n", result_label(&item.result)));
    }
    if let Some(duration_ms) = item.duration_ms {
        out.push_str(&format!("  耗时：{duration_ms} ms\n"));
    }
    if !item.detail.is_empty() {
        out.push_str(&format!("  详情：{}\n", item.detail));
    }
    if !item.error.is_empty() {
        out.push_str(&format!("  错误：{}\n", item.error));
    }
    out.push('\n');
}

fn format_ts(ts: i64) -> String {
    Local
        .timestamp_millis_opt(ts)
        .single()
        .map(|value| value.format("%Y-%m-%d %H:%M:%S%.3f").to_string())
        .unwrap_or_else(|| ts.to_string())
}

fn level_label(level: &str) -> String {
    match level {
        "info" => "信息".to_string(),
        "warn" => "警告".to_string(),
        "error" => "错误".to_string(),
        other => other.to_string(),
    }
}

fn category_label(category: &str) -> String {
    match category {
        "app" => "应用".to_string(),
        "connection" => "连接".to_string(),
        "sftp" => "远程文件".to_string(),
        "local_file" => "本地文件".to_string(),
        "config" => "配置".to_string(),
        "security" => "安全".to_string(),
        other => other.to_string(),
    }
}

fn result_label(result: &str) -> String {
    match result {
        "success" => "成功".to_string(),
        "failure" => "失败".to_string(),
        "cancelled" => "已取消".to_string(),
        other => other.to_string(),
    }
}

#[cfg(unix)]
fn harden_dir(path: &Path) {
    use std::os::unix::fs::PermissionsExt;

    if let Ok(md) = fs::metadata(path) {
        let mut perms = md.permissions();
        perms.set_mode(0o700);
        let _ = fs::set_permissions(path, perms);
    }
}

#[cfg(not(unix))]
fn harden_dir(_path: &Path) {}

#[cfg(unix)]
fn harden_file(path: &Path) {
    use std::os::unix::fs::PermissionsExt;

    if let Ok(md) = fs::metadata(path) {
        let mut perms = md.permissions();
        perms.set_mode(0o600);
        let _ = fs::set_permissions(path, perms);
    }
}

#[cfg(not(unix))]
fn harden_file(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn temp_logger() -> (OperationLogger, PathBuf) {
        let dir = std::env::temp_dir().join(format!("anoterm-log-test-{}", Uuid::new_v4()));
        (OperationLogger::new(dir.clone()), dir)
    }

    #[test]
    fn writes_reads_and_filters_logs() {
        let (logger, dir) = temp_logger();
        logger.log(
            OperationLogDraft::info("connection", "connect")
                .with_target("生产服务器 (root@10.0.0.1:22)")
                .with_detail("会话已建立")
                .with_duration(Duration::from_millis(823)),
        );
        logger.log(
            OperationLogDraft::error("sftp", "sftp_remove")
                .with_target("/tmp/a.txt")
                .with_error("权限不足"),
        );

        let page = logger.list(&LogFilter::default(), 50, 0).unwrap();
        assert_eq!(page.total, 2);
        assert_eq!(page.items.len(), 2);
        assert!(page.items.iter().any(|item| item.action == "sftp_remove"));

        let filter = LogFilter {
            keyword: "生产".into(),
            level: "info".into(),
            ..Default::default()
        };
        let page = logger.list(&filter, 50, 0).unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].action, "connect");

        let paged = logger.list(&LogFilter::default(), 1, 1).unwrap();
        assert_eq!(paged.total, 2);
        assert_eq!(paged.items.len(), 1);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn skips_corrupt_lines_and_exports_readable_log() {
        let (logger, dir) = temp_logger();
        logger.log(
            OperationLogDraft::info("connection", "connect")
                .with_target("测试主机 (root@127.0.0.1:22)")
                .with_detail("会话已建立"),
        );

        let log_path = dir.join(log_file_name(Local::now().date_naive()));
        {
            let mut file = OpenOptions::new().append(true).open(&log_path).unwrap();
            file.write_all(b"garbage line\n").unwrap();
        }
        assert_eq!(logger.list(&LogFilter::default(), 50, 0).unwrap().total, 1);

        let export_path =
            std::env::temp_dir().join(format!("anoterm-log-export-{}.log", Uuid::new_v4()));
        let count = logger.export(&export_path, &LogFilter::default()).unwrap();
        assert_eq!(count, 1);
        let content = std::fs::read_to_string(&export_path).unwrap();
        assert!(content.contains("Anoterm 操作日志"));
        assert!(content.contains("测试主机 (root@127.0.0.1:22)"));
        assert!(content.contains("结果：成功"));

        std::fs::remove_file(&export_path).ok();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rejects_export_inside_log_dir() {
        let (logger, dir) = temp_logger();
        let result = logger.export(&dir.join("export.log"), &LogFilter::default());
        assert!(result.is_err());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn prune_keeps_last_seven_days() {
        let dir = std::env::temp_dir().join(format!("anoterm-log-prune-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
        let old = today.checked_sub_days(Days::new(7)).unwrap();
        let kept = today.checked_sub_days(Days::new(6)).unwrap();
        std::fs::write(dir.join(log_file_name(old)), "").unwrap();
        std::fs::write(dir.join(log_file_name(kept)), "").unwrap();

        let removed = prune_logs(&dir, today).unwrap();
        assert_eq!(removed, 1);
        assert!(!dir.join(log_file_name(old)).exists());
        assert!(dir.join(log_file_name(kept)).exists());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn clear_removes_all_log_files() {
        let (logger, dir) = temp_logger();
        logger.log(OperationLogDraft::info("app", "app_start"));
        assert_eq!(logger.list(&LogFilter::default(), 50, 0).unwrap().total, 1);

        let removed = logger.clear().unwrap();
        assert_eq!(removed, 1);
        assert_eq!(logger.list(&LogFilter::default(), 50, 0).unwrap().total, 0);

        std::fs::remove_dir_all(&dir).ok();
    }
}
