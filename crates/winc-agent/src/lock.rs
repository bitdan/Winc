//! 锁文件：`claude` 从这里找到端口对应的令牌和工作区。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use winc_config::Json;

/// 存放锁文件的目录：`$CLAUDE_CONFIG_DIR/ide`，没设置时为 `~/.claude/ide`；找不到主目录时为
/// `None`。
pub fn lock_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir).join("ide"));
    }
    let home = match cfg!(windows) {
        true => std::env::var_os("USERPROFILE"),
        false => std::env::var_os("HOME"),
    };
    Some(
        PathBuf::from(home.filter(|h| !h.is_empty())?)
            .join(".claude")
            .join("ide"),
    )
}

/// 锁文件的内容。
pub fn contents(folders: &[PathBuf], ide_name: &str, token: &str) -> String {
    let folders = folders
        .iter()
        .map(|f| Json::String(f.to_string_lossy().into_owned()))
        .collect();
    let mut map = BTreeMap::new();
    map.insert(
        "pid".to_owned(),
        Json::Number(f64::from(std::process::id())),
    );
    map.insert("workspaceFolders".to_owned(), Json::Array(folders));
    map.insert("ideName".to_owned(), Json::String(ide_name.to_owned()));
    map.insert("transport".to_owned(), Json::String("ws".to_owned()));
    map.insert("runningInWindows".to_owned(), Json::Bool(cfg!(windows)));
    map.insert("authToken".to_owned(), Json::String(token.to_owned()));
    Json::Object(map).compact()
}

/// 写入端口 `port` 的锁文件，返回它的路径。
///
/// # Errors
///
/// 找不到主目录，或目录、文件无法写入时返回错误。
pub fn write(
    port: u16,
    folders: &[PathBuf],
    ide_name: &str,
    token: &str,
) -> std::io::Result<PathBuf> {
    let dir = lock_dir().ok_or_else(|| std::io::Error::other("no home directory"))?;
    write_in(&dir, port, &contents(folders, ide_name, token))
}

/// 在目录 `dir` 中写入端口 `port` 的锁文件。
///
/// 锁文件里有连接令牌：Unix 上目录设为只有本人能进（0700），文件只有本人能读写（0600），
/// 同一台机器上的其他用户读不到令牌。Windows 上用户目录本来就只有本人能访问，不另设权限。
fn write_in(dir: &Path, port: u16, text: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let path = dir.join(format!("{port}.lock"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&path)?;
    // `mode` 只对新建的文件生效：改写已有的锁文件（工作区变了）时也收紧一次。
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    std::io::Write::write_all(&mut file, text.as_bytes())?;
    Ok(path)
}

/// 删除锁文件；已不存在时忽略。
pub fn remove(path: &Path) {
    let _ = std::fs::remove_file(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contents_carry_the_fields_claude_reads() {
        let text = contents(&[PathBuf::from("/work/a")], "Winc", "t-1");
        let json = Json::parse(&text).unwrap();
        assert_eq!(json.get("ideName").and_then(Json::as_str), Some("Winc"));
        assert_eq!(json.get("transport").and_then(Json::as_str), Some("ws"));
        assert_eq!(json.get("authToken").and_then(Json::as_str), Some("t-1"));
        let folders = json
            .get("workspaceFolders")
            .and_then(Json::as_array)
            .unwrap();
        assert_eq!(folders[0].as_str(), Some("/work/a"));
        assert!(json.get("pid").and_then(Json::as_number).is_some());
    }

    #[test]
    fn rewriting_replaces_the_file_and_keeps_it_private() {
        let dir = std::env::temp_dir().join(format!("winc-agent-lock-{}", std::process::id()));
        let dir = dir.join("ide");
        let path = write_in(&dir, 4242, "a longer first version").unwrap();
        assert_eq!(path, dir.join("4242.lock"));
        write_in(&dir, 4242, "short").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "short");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&dir), 0o700);
            assert_eq!(mode(&path), 0o600);
        }
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }
}
