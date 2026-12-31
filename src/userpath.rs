//! Adds the shim folder to the user PATH without rewriting what is there:
//! the registry value is read unexpanded and written back with the same
//! kind, so %VAR% entries survive.

/// The registry key under HKCU that holds the user environment.
pub const ENVIRONMENT: &str = "Environment";

const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$dir = $env:PAK_SHIM_DIR
$key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($env:PAK_REG_KEY)
$raw = [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
$kind = [Microsoft.Win32.RegistryValueKind]::ExpandString
if ($key.GetValueNames() -contains 'Path') { $kind = $key.GetValueKind('Path') }
$have = @($raw -split ';' | Where-Object { $_ } | ForEach-Object {
    [Environment]::ExpandEnvironmentVariables($_).TrimEnd('\') })
if ($have -contains $dir.TrimEnd('\')) { 'already there'; exit 0 }
$new = $dir
if ($raw) { $new = $raw.TrimEnd(';') + ';' + $dir }
$key.SetValue('Path', $new, $kind)
# Tell running programs that the environment changed.
if ($env:PAK_REG_KEY -eq 'Environment') {
    [Environment]::SetEnvironmentVariable('PAK_PATH_REFRESH', $null, 'User')
}
'added'
"#;

/// `key` is ENVIRONMENT in real use; tests pass a throwaway key.
pub fn add_to_path(key: &str, dir: &str) -> Result<String, String> {
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .env("PAK_REG_KEY", key).env("PAK_SHIM_DIR", dir)
        .output().map_err(|e| format!("cannot start powershell: {e}"))?;
    let said = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || (said != "added" && said != "already there") {
        return Err(format!("PATH was not changed: {}",
                           String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(said)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::process::Command;

    /// A key of our own under HKCU\Software, deleted on drop.
    struct TestKey(String);
    impl TestKey {
        fn new(tag: &str) -> Self {
            TestKey(format!("Software\\pak-test-{}-{tag}", std::process::id()))
        }
        fn full(&self) -> String { format!("HKCU\\{}", self.0) }
        fn set(&self, kind: &str, value: &str) {
            assert!(Command::new("reg")
                .args(["add", &self.full(), "/v", "Path", "/t", kind, "/d", value, "/f"])
                .output().unwrap().status.success());
        }
        fn query(&self) -> String {
            String::from_utf8_lossy(&Command::new("reg")
                .args(["query", &self.full(), "/v", "Path"]).output().unwrap().stdout).into()
        }
    }
    impl Drop for TestKey {
        fn drop(&mut self) {
            let _ = Command::new("reg").args(["delete", &self.full(), "/f"]).output();
        }
    }
    fn line(kind: &str, value: &str) -> String { format!("Path    {kind}    {value}\r\n") }

    #[test] fn setup_path_keeps_unexpanded_entries_and_kind() {
        for (kind, tag) in [("REG_EXPAND_SZ", "a"), ("REG_SZ", "b")] {
            let k = TestKey::new(tag);
            k.set(kind, r"%USERPROFILE%\bin;C:\x;");
            assert_eq!(add_to_path(&k.0, r"C:\pak\shims").unwrap(), "added");
            assert!(k.query().contains(&line(kind, r"%USERPROFILE%\bin;C:\x;C:\pak\shims")),
                    "{}", k.query());
            assert_eq!(add_to_path(&k.0, r"C:\PAK\shims\").unwrap(), "already there");
        }
    }
    #[test] fn setup_path_recognises_an_entry_written_with_variables() {
        let k = TestKey::new("c");
        k.set("REG_EXPAND_SZ", r"%USERPROFILE%\.pak\shims");
        let dir = format!(r"{}\.pak\shims", std::env::var("USERPROFILE").unwrap());
        assert_eq!(add_to_path(&k.0, &dir).unwrap(), "already there");
    }
    #[test] fn setup_path_creates_a_missing_value_as_expandable() {
        let k = TestKey::new("d");
        add_to_path(&k.0, r"C:\it's $odd\shims").unwrap();
        assert!(k.query().contains(&line("REG_EXPAND_SZ", r"C:\it's $odd\shims")), "{}", k.query());
    }
}
