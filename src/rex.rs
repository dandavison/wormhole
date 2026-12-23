use crate::project::Project;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub foreground_pid: Option<u32>,
    pub foreground_name: Option<String>,
    pub foreground_cwd: Option<String>,
    pub all_pids: Vec<u32>,
}

pub fn parse_sessions_json(_json: &str) -> Result<Vec<Session>, String> {
    todo!()
}

pub fn find_app_client_id(_json: &str) -> Result<String, String> {
    todo!()
}

pub fn parse_split_ratio(_size: Option<&str>) -> Result<Option<u8>, String> {
    todo!()
}

pub fn parse_created_session_json(_json: &str) -> Result<(String, Option<String>), String> {
    todo!()
}

pub fn parse_process_json(_json: &str) -> Result<ProcessInfo, String> {
    todo!()
}

pub fn exists(_project: &Project) -> bool {
    todo!()
}

pub fn window_names() -> Vec<String> {
    todo!()
}

pub fn project_directories() -> Vec<String> {
    todo!()
}

pub fn visible_pane_directories() -> Vec<String> {
    todo!()
}

pub fn open(_project: &Project, _select: bool) -> Result<(), String> {
    todo!()
}

pub fn close(_project: &Project) {
    todo!()
}

pub fn run_in_pane(_project: &Project, _cwd: &str, _cmd: &str) {
    todo!()
}

pub fn focus_pane_running(_project: &Project, _cmd: &str) -> bool {
    todo!()
}

pub fn focus_pane_with_pid(_pid: u32) -> bool {
    todo!()
}

pub fn display_message(_message: &str) {
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_sessions_json() {
        let json = r#"{
            "sessions": [
                {"session_id": "session:aaa", "label": "wormhole"},
                {"session_id": "session:bbb", "label": "delta-tui:finder-apps"}
            ]
        }"#;
        assert_eq!(
            parse_sessions_json(json).unwrap(),
            vec![
                Session {
                    id: "session:aaa".into(),
                    label: "wormhole".into(),
                },
                Session {
                    id: "session:bbb".into(),
                    label: "delta-tui:finder-apps".into(),
                },
            ]
        );
    }

    #[test]
    fn test_find_app_client_id_selects_app_client() {
        let json = r#"{
            "clients": [
                {"client_id": "client:peer", "connection_state": "connected"},
                {
                    "client_id": "client:app-1",
                    "info": {"kind": "app", "name": "Rex"},
                    "connection_state": "connected"
                },
                {
                    "client_id": "client:cli-1",
                    "info": {"kind": "cli", "name": "rex"},
                    "connection_state": "connected"
                }
            ]
        }"#;
        assert_eq!(find_app_client_id(json).unwrap(), "client:app-1");
    }

    #[test]
    fn test_find_app_client_id_errors_when_no_app_connected() {
        let json = r#"{
            "clients": [
                {
                    "client_id": "client:cli-1",
                    "info": {"kind": "cli", "name": "rex"},
                    "connection_state": "connected"
                }
            ]
        }"#;
        assert!(find_app_client_id(json).is_err());
    }

    #[test]
    fn test_parse_split_ratio_accepts_percentages_only() {
        assert_eq!(parse_split_ratio(None).unwrap(), None);
        assert_eq!(parse_split_ratio(Some("50%")).unwrap(), Some(50));
        assert_eq!(parse_split_ratio(Some("1%")).unwrap(), Some(1));
        assert_eq!(parse_split_ratio(Some("99%")).unwrap(), Some(99));
        // Cell counts and out-of-range percentages must error, never fall back.
        assert!(parse_split_ratio(Some("80")).is_err());
        assert!(parse_split_ratio(Some("0%")).is_err());
        assert!(parse_split_ratio(Some("100%")).is_err());
        assert!(parse_split_ratio(Some("abc%")).is_err());
    }

    #[test]
    fn test_parse_created_session_json() {
        let json = r#"{
            "session_id": "session:123",
            "initial_windows": [
                {"window_id": "window:456", "block_ids": ["block:789"]}
            ]
        }"#;
        assert_eq!(
            parse_created_session_json(json).unwrap(),
            ("session:123".into(), Some("block:789".into()))
        );
    }

    #[test]
    fn test_parse_process_json() {
        let json = r#"{
            "last_exit": null,
            "child": {"pid": 20076, "name": "login"},
            "foreground": {
                "pid": 20092,
                "name": "claude",
                "cwd": "/Users/dan/src/wormhole"
            },
            "ancestors": [
                {"pid": 20076, "name": "login"},
                {"pid": 20080, "name": "zsh"}
            ]
        }"#;
        let info = parse_process_json(json).unwrap();
        assert_eq!(info.foreground_pid, Some(20092));
        assert_eq!(info.foreground_name.as_deref(), Some("claude"));
        assert_eq!(
            info.foreground_cwd.as_deref(),
            Some("/Users/dan/src/wormhole")
        );
        assert!(info.all_pids.contains(&20092));
        assert!(info.all_pids.contains(&20080));
        assert!(info.all_pids.contains(&20076));
    }
}
