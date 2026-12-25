//! Servers reached through AWS SSM Session Manager: plain SSH whose transport is an SSM tunnel
//! (`AWS-StartSSHSession`), so terminals, SFTP, tmux and `ssh_exec` work exactly as with a
//! direct connection and the server needs no open port.
//!
//! `ssh` runs this same executable as its `ProxyCommand` ([`proxy_main`]). Without a private key
//! of the user's, it first authorizes Fragua's own key for 60 s with EC2 Instance Connect.
//! Credentials are the AWS CLI's (profile); none are stored here.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use workspace_state::{SshServer, SsmTarget};

use crate::{control_dir, os, run_with_timeout};

/// First argument that makes the app's executable act as the proxy.
pub const PROXY_FLAG: &str = "--ssm-proxy";
/// Opening the tunnel takes a few AWS calls: added to the timeouts of background operations.
pub const EXTRA_TIME: Duration = Duration::from_secs(30);

/// `i-…` (EC2) or `mi-…` (hybrid) instance id.
pub fn valid_instance(id: &str) -> bool {
    id.strip_prefix("mi-").or_else(|| id.strip_prefix("i-")).is_some_and(|h| h.len() >= 8 && h.chars().all(|c| c.is_ascii_hexdigit()))
}

/// A region or profile name that can't be taken for an option or break the proxy's command line.
pub fn valid_name(s: &str) -> bool {
    !s.starts_with('-') && s.chars().all(|c| c.is_alphanumeric() || " ._-@/+:".contains(c))
}

/// `ssh` options that send the connection through SSM.
pub(crate) fn options(server: &SshServer, target: &SsmTarget, batch: bool) -> Vec<String> {
    let exe = std::env::current_exe().unwrap_or_else(|_| "juan-terminal".into());
    let own_key = server.identity_file.is_none();
    let mut v = vec!["-o".into(), format!("ProxyCommand={}", proxy_command(&exe, server, target, own_key, batch))];
    if own_key {
        let key = own_key_path();
        if let Err(e) = ensure_key(&key) {
            note(&server.host, &format!("{e:#}"));
        }
        v.extend(["-i".into(), key.display().to_string(), "-o".into(), "IdentitiesOnly=yes".into()]);
    }
    v
}

fn proxy_command(exe: &Path, server: &SshServer, t: &SsmTarget, own_key: bool, batch: bool) -> String {
    // ssh expands % and hands the line to the shell.
    let q = |s: &str| {
        let s = s.replace('%', "%%");
        if cfg!(windows) { format!("\"{s}\"") } else { crate::shell_quote(&s) }
    };
    let flag = |b: bool| if b { "1" } else { "0" };
    format!("{} {PROXY_FLAG} {} %p %r {} {} {} {}", q(&exe.display().to_string()), q(&server.host), q(&t.region), q(&t.profile), flag(own_key), flag(batch))
}

fn own_key_path() -> PathBuf {
    control_dir().join("ssm_ed25519")
}

fn public_path(key: &Path) -> PathBuf {
    key.with_extension("pub")
}

/// Create Fragua's key pair the first time.
fn ensure_key(key: &Path) -> Result<()> {
    if key.is_file() && public_path(key).is_file() {
        return Ok(());
    }
    let tmp = key.with_file_name(format!("ssm-new-{}", std::process::id()));
    let out = os::command("ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-C", "fragua-ssm", "-f"]).arg(&tmp).stdin(Stdio::null()).output().context("ssh-keygen")?;
    if !out.status.success() {
        bail!("ssh-keygen: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    std::fs::rename(public_path(&tmp), public_path(key))?;
    std::fs::rename(&tmp, key)?;
    Ok(())
}

// ---- errors ------------------------------------------------------------------------------------
// With ControlPersist, ssh sends its proxy's stderr to /dev/null: the reason goes to a file.

fn note_path(instance: &str) -> PathBuf {
    control_dir().join(format!("{instance}.err"))
}

fn note(instance: &str, msg: &str) {
    if valid_instance(instance) {
        let _ = std::fs::write(note_path(instance), msg);
    }
}

/// `ssh`'s error with the tunnel's own reason first, when there is one.
pub(crate) fn explain(server: &SshServer, ssh_error: &str) -> String {
    let why = server.ssm.as_ref().and_then(|_| std::fs::read_to_string(note_path(&server.host)).ok()).unwrap_or_default();
    match why.trim() {
        "" => ssh_error.to_string(),
        why => format!("{why}\n{ssh_error}"),
    }
}

// ---- proxy -------------------------------------------------------------------------------------

/// Usual install folders added to `PATH`: apps opened from Finder don't get the shell's.
fn path_with_tools() -> std::ffi::OsString {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if cfg!(unix) {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/local/sessionmanagerplugin/bin"].map(PathBuf::from));
    }
    std::env::join_paths(dirs).unwrap_or_default()
}

fn installed(tool: &str) -> bool {
    let file = if cfg!(windows) { format!("{tool}.exe") } else { tool.to_string() };
    std::env::split_paths(&path_with_tools()).any(|d| d.join(&file).is_file())
}

fn check_tools() -> Result<()> {
    if !installed("aws") {
        bail!("The AWS CLI is not installed (brew install awscli).");
    }
    if !installed("session-manager-plugin") {
        bail!("The Session Manager plugin is not installed (brew install --cask session-manager-plugin).");
    }
    Ok(())
}

fn aws(region: &str, profile: &str, args: &[&str]) -> Command {
    let mut c = os::command("aws");
    c.env("PATH", path_with_tools()).env("AWS_PAGER", "").args(args);
    if !region.is_empty() {
        c.args(["--region", region]);
    }
    if !profile.is_empty() {
        c.args(["--profile", profile]);
    }
    c
}

/// Entry point for `<app> --ssm-proxy instance port user region profile own_key batch`.
/// On Unix it becomes the `aws` process and only returns on failure.
pub fn proxy_main(args: &[String]) -> i32 {
    let [instance, port, user, region, profile, own_key, batch] = args else {
        eprintln!("usage: {PROXY_FLAG} instance port user region profile own_key batch");
        return 2;
    };
    note(instance, "");
    match tunnel(instance, port, user, region, profile, own_key == "1", batch == "1") {
        Ok(code) => code,
        Err(e) => {
            let msg = format!("AWS SSM: {e:#}");
            note(instance, &msg);
            if let Some(mut tty) = terminal(batch == "1") {
                let _ = writeln!(tty, "{msg}\r");
            }
            1
        }
    }
}

/// The user's terminal, for a connection made in one.
fn terminal(batch: bool) -> Option<std::fs::File> {
    if batch || cfg!(windows) { None } else { std::fs::OpenOptions::new().write(true).open("/dev/tty").ok() }
}

fn tunnel(instance: &str, port: &str, user: &str, region: &str, profile: &str, own_key: bool, batch: bool) -> Result<i32> {
    if !valid_instance(instance) || !valid_name(region) || !valid_name(profile) || port.parse::<u16>().is_err() {
        bail!("invalid instance, region, profile or port");
    }
    check_tools()?;
    if own_key {
        let key = format!("file://{}", public_path(&own_key_path()).display());
        let mut c = aws(region, profile, &["ec2-instance-connect", "send-ssh-public-key", "--instance-id", instance, "--instance-os-user", user, "--ssh-public-key", &key]);
        let out = c.stdin(Stdio::null()).output().context("aws")?;
        if !out.status.success() {
            bail!("couldn't authorize the key with EC2 Instance Connect. Set a private key in the server, or allow ec2-instance-connect:SendSSHPublicKey.\n{}", String::from_utf8_lossy(&out.stderr).trim());
        }
    }
    let mut c = aws(region, profile, &["ssm", "start-session", "--target", instance, "--document-name", "AWS-StartSSHSession", "--parameters", &format!("portNumber={port}")]);
    let err = terminal(batch).map_or_else(|| std::fs::File::create(note_path(instance)), Ok)?;
    c.stderr(err);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(c.exec().into())
    }
    #[cfg(not(unix))]
    Ok(c.status()?.code().unwrap_or(1))
}

// ---- finding instances -------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instance {
    pub id: String,
    /// `Name` tag, when it can be read.
    pub name: String,
    pub platform: String,
    pub online: bool,
}

impl Instance {
    /// Login user of the platform's official image.
    pub fn default_user(&self) -> &'static str {
        let p = self.platform.to_lowercase();
        if p.contains("ubuntu") {
            "ubuntu"
        } else if p.contains("debian") {
            "admin"
        } else if p.contains("amazon") || p.contains("red hat") || p.contains("suse") {
            "ec2-user"
        } else {
            ""
        }
    }
}

/// Linux/macOS instances SSM manages in that region, online ones first.
pub fn list_instances(region: &str, profile: &str) -> Result<Vec<Instance>> {
    if !valid_name(region) || !valid_name(profile) {
        bail!("Invalid region or profile");
    }
    check_tools()?;
    let run = |args: &[&str]| -> Result<String> {
        let out = run_with_timeout(&mut aws(region, profile, args), None, Duration::from_secs(40))?;
        match out.code {
            Some(0) => Ok(out.stdout),
            None => bail!("AWS didn't answer in time"),
            Some(_) => bail!("{}", out.stderr.trim()),
        }
    };
    let info = run(&["ssm", "describe-instance-information", "--output", "json", "--query", "InstanceInformationList[?PlatformType!='Windows'].[InstanceId,PingStatus,PlatformName,Name]"])?;
    // Names are a nicety: many users can use SSM but not describe EC2.
    let tags = run(&["ec2", "describe-instances", "--output", "json", "--query", "Reservations[].Instances[].[InstanceId,Tags[?Key=='Name']|[0].Value]"]).unwrap_or_default();
    parse_instances(&info, &tags)
}

fn parse_instances(info: &str, tags: &str) -> Result<Vec<Instance>> {
    let rows: Vec<Vec<Option<String>>> = serde_json::from_str(info).context("unexpected answer from AWS")?;
    let names: Vec<Vec<Option<String>>> = serde_json::from_str(tags).unwrap_or_default();
    let cell = |r: &[Option<String>], i: usize| r.get(i).cloned().flatten().unwrap_or_default();
    let mut v: Vec<Instance> = rows
        .iter()
        .map(|r| {
            let id = cell(r, 0);
            let tag = names.iter().find(|n| cell(n, 0) == id).map(|n| cell(n, 1)).unwrap_or_default();
            Instance { name: if tag.is_empty() { cell(r, 3) } else { tag }, platform: cell(r, 2), online: cell(r, 1) == "Online", id }
        })
        .collect();
    v.sort_by(|a, b| b.online.cmp(&a.online).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())).then_with(|| a.id.cmp(&b.id)));
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(key: Option<&str>) -> SshServer {
        SshServer {
            host: "i-0123456789abcdef0".into(),
            user: "ubuntu".into(),
            identity_file: key.map(Into::into),
            ssm: Some(SsmTarget { region: "us-east-1".into(), profile: "it's 100%".into() }),
            ..Default::default()
        }
    }

    #[test]
    fn ids_and_names() {
        assert!(valid_instance("i-0123456789abcdef0") && valid_instance("mi-0123456789abcdef0"));
        for bad in ["", "i-", "10.0.0.5", "i-0123;rm -rf", "../i-01234567", "-i-01234567"] {
            assert!(!valid_instance(bad), "{bad}");
        }
        assert!(valid_name("") && valid_name("us-east-1") && valid_name("my profile"));
        assert!(!valid_name("--debug") && !valid_name("a;b") && !valid_name("$(x)"));
    }

    #[test]
    #[cfg(unix)]
    fn proxy_command_is_quoted() {
        let s = server(Some("/k/id"));
        let c = proxy_command(Path::new("/Apps/My App/bin"), &s, s.ssm.as_ref().unwrap(), false, true);
        assert_eq!(c, r"'/Apps/My App/bin' --ssm-proxy 'i-0123456789abcdef0' %p %r 'us-east-1' 'it'\''s 100%%' 0 1");
    }

    #[test]
    fn tunnel_goes_in_every_ssh_command() {
        let s = server(Some("/k/id"));
        for args in [crate::interactive_args(&s), crate::persistent_shell_args(&s, "fragua-t1"), crate::base_options(&s, true)] {
            assert!(args.iter().any(|a| a.starts_with("ProxyCommand=")), "{args:?}");
            assert!(args.windows(2).any(|w| w == ["-i", "/k/id"]));
        }
        let plain = SshServer { ssm: None, ..s };
        assert!(!crate::base_options(&plain, true).iter().any(|a| a.starts_with("ProxyCommand=")));
    }

    #[test]
    fn instances_with_and_without_names() {
        let info = r#"[["i-0bbbbbbb1","ConnectionLost","Ubuntu",null],["i-0aaaaaaa1","Online","Amazon Linux",null],["mi-0ccccccc1","Online","Debian GNU/Linux","office"]]"#;
        let v = parse_instances(info, r#"[["i-0aaaaaaa1","api"],["i-0zzz",null]]"#).unwrap();
        let short: Vec<_> = v.iter().map(|i| (i.name.as_str(), i.online, i.default_user())).collect();
        assert_eq!(short, [("api", true, "ec2-user"), ("office", true, "admin"), ("", false, "ubuntu")]);
        assert_eq!(parse_instances(info, "").unwrap().len(), 3);
    }

    /// Real AWS (needs credentials): `FRAGUA_SSM_REGION=… FRAGUA_SSM_PROFILE=… cargo test -p ssh_remote -- --ignored lists_real`.
    #[test]
    #[ignore]
    fn lists_real_instances() {
        let var = |k: &str| std::env::var(k).unwrap_or_default();
        let v = list_instances(&var("FRAGUA_SSM_REGION"), &var("FRAGUA_SSM_PROFILE")).unwrap();
        for i in &v {
            println!("{} {:?} {} online={} user={}", i.id, i.name, i.platform, i.online, i.default_user());
        }
        assert!(!v.is_empty());
    }
}
