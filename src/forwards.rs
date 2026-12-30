//! Persistent SSH port forwards: specs defined in config.json, run as
//! contained `ssh -N` children, started/stopped from the palette.
//!
//! The trust rule is the SSH tab's: System32's `ssh.exe`, a password only
//! through the card (`askpass.rs`), and `ExitOnForwardFailure` so a refused bind exits
//! instead of leaving a tunnel that silently does nothing. The child lives
//! in a kill-on-close job: a forward never outlives the window.

use std::path::Path;

use crate::ssh::{self, SshError};

/// One forward. `listen_port` is the listening end (local for `-L`, remote
/// for `-R`); `target_host:target_port` is where the traffic goes.
///
/// ```json
/// { "ssh_forwards": [
///   { "host": "db.example.com", "listen_port": 5432,
///     "target_host": "localhost", "target_port": 5432, "auto_start": true }
/// ] }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Spec {
    /// SSH destination token: a config alias or `user@host`, `:port` allowed.
    pub host: String,
    pub listen_port: u16,
    pub target_host: String,
    pub target_port: u16,
    /// `-R`: the remote end listens. Default `-L` (local).
    pub remote: bool,
    /// Start with the window (never in an elevated one).
    pub auto_start: bool,
}

impl Default for Spec {
    fn default() -> Self {
        Self {
            host: String::new(),
            listen_port: 0,
            target_host: "localhost".into(),
            target_port: 0,
            remote: false,
            auto_start: false,
        }
    }
}

/// The host rules are the SSH tab's rules — one validator, not a second
/// copy. Ports must be nonzero; `target_host` is a name alone, since its
/// port has a field and it has no user.
pub fn validate(spec: &Spec) -> Result<(), SshError> {
    ssh::target_from_token(&spec.host)?;
    if !ssh::is_host_name(&spec.target_host) {
        return Err(SshError::BadHost);
    }
    if spec.listen_port == 0 || spec.target_port == 0 {
        return Err(SshError::BadHost);
    }
    Ok(())
}

/// Argv for `ssh -N`, program not included. The tunnel flags stand before
/// the `--` that guards the destination; identity validation is
/// `build_ssh_args`' own.
pub fn forward_args(
    spec: &Spec,
    identity: Option<&Path>,
    asks: bool,
) -> Result<Vec<String>, SshError> {
    validate(spec)?;
    let mut target = ssh::target_from_token(&spec.host)?;
    target.identity = identity.map(Path::to_path_buf);
    let mut args = ssh::build_ssh_args(&target)?;
    let dash = args
        .iter()
        .position(|a| a == "--")
        .ok_or(SshError::BadHost)?;
    let tunnel = format!(
        "{}:{}:{}",
        spec.listen_port, spec.target_host, spec.target_port
    );
    let extra = [
        "-N",
        "-o",
        ssh::batch_mode(asks),
        "-o",
        "ExitOnForwardFailure=yes",
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=4",
        if spec.remote { "-R" } else { "-L" },
        &tunnel,
    ];
    args.splice(dash..dash, extra.iter().map(|s| s.to_string()));
    Ok(args)
}

/// Why a forward ended, from what ssh wrote to stderr: its last line, which
/// is the verdict after any warning or host-key notice above it.
pub fn reason(stderr: &str) -> Option<&str> {
    ssh::changed_key(stderr).or_else(|| stderr.lines().map(str::trim).rfind(|l| !l.is_empty()))
}

/// Whether another program has the local port. ssh listens on 127.0.0.1 and on
/// ::1, and goes on when it gets one of the two, `ExitOnForwardFailure` or
/// not: what connects to the port then reaches the other program. Only a port
/// in use counts, since a PC without IPv6 has no ::1 to give.
pub fn port_taken(spec: &Spec, stderr: &str) -> bool {
    let taken = |l: &str| l.ends_with("Permission denied") || l.ends_with("in use");
    let port = format!("]:{}: ", spec.listen_port);
    !spec.remote
        && stderr
            .lines()
            .map(str::trim)
            .any(|l| l.starts_with("bind [") && l.contains(&port) && taken(l))
}

/// The palette row label: direction, host, and the tunnel shape.
pub fn label(spec: &Spec) -> String {
    format!(
        "{} {}:{} → {}:{}",
        if spec.remote { "-R" } else { "-L" },
        spec.host,
        spec.listen_port,
        spec.target_host,
        spec.target_port
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> Spec {
        Spec {
            host: "db.example.com".into(),
            listen_port: 5432,
            target_host: "localhost".into(),
            target_port: 5432,
            ..Default::default()
        }
    }

    #[test]
    fn validation_reuses_the_ssh_host_rules() {
        assert!(validate(&spec()).is_ok());
        let mut bad = spec();
        bad.host = "-oProxyCommand=evil".into();
        assert!(validate(&bad).is_err());
        bad = spec();
        bad.host = String::new();
        assert!(validate(&bad).is_err());
        bad = spec();
        bad.target_host = "user@elsewhere".into();
        assert!(validate(&bad).is_err());
        bad = spec();
        bad.target_host = "a b".into();
        assert!(validate(&bad).is_err());
        bad = spec();
        bad.listen_port = 0;
        assert!(validate(&bad).is_err());
        bad = spec();
        bad.target_port = 0;
        assert!(validate(&bad).is_err());
    }

    #[test]
    fn argv_is_no_command_key_only_and_exits_on_a_refused_bind() {
        let args = forward_args(&spec(), None, false).unwrap();
        assert_eq!(
            args,
            vec![
                "-N",
                "-o",
                "BatchMode=yes",
                "-o",
                "ExitOnForwardFailure=yes",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=4",
                "-L",
                "5432:localhost:5432",
                "--",
                "db.example.com",
            ]
        );
        let mut remote = spec();
        remote.remote = true;
        let args = forward_args(&remote, None, true).unwrap();
        assert!(args.contains(&"-R".to_string()));
        assert!(!args.contains(&"-L".to_string()));
        let key = Path::new(r"C:\Users\a\.ssh\id_ed25519");
        let args = forward_args(&spec(), Some(key), false).unwrap();
        let dash = args.iter().position(|a| a == "--").unwrap();
        assert!(args[..dash]
            .windows(2)
            .any(|w| w == ["-i", &key.display().to_string()]));
        assert_eq!(args.last().unwrap(), "db.example.com");
    }

    #[test]
    fn the_reason_is_the_last_thing_ssh_said() {
        let said = "Warning: Permanently added 'h'.\r\nssh: connect to host h port 22: Connection refused\r\n\r\n";
        assert_eq!(
            reason(said),
            Some("ssh: connect to host h port 22: Connection refused")
        );
        assert_eq!(reason(" \r\n"), None);
    }

    #[test]
    fn a_port_another_program_has_is_seen() {
        let mut local = spec();
        local.remote = false;
        local.listen_port = 18099;
        let said = "Warning: added.\r\nbind [127.0.0.1]:18099: Permission denied\r\n";
        assert!(port_taken(&local, said));
        assert!(port_taken(
            &local,
            "bind [::1]:18099: Address already in use"
        ));
        for other in [
            "",
            "bind [::1]:18099: Cannot assign requested address",
            "bind [127.0.0.1]:1809: Permission denied",
            "me@host: Permission denied",
        ] {
            assert!(!port_taken(&local, other), "{other}");
        }
        local.remote = true;
        assert!(!port_taken(&local, said));
    }

    #[test]
    fn the_label_shows_direction_and_tunnel_shape() {
        assert_eq!(label(&spec()), "-L db.example.com:5432 → localhost:5432");
        let mut remote = spec();
        remote.remote = true;
        assert!(label(&remote).starts_with("-R "));
    }

    #[test]
    fn specs_round_trip_through_json_with_defaults() {
        let json = r#"{"host":"h","listen_port":8080,"target_port":80}"#;
        let parsed: Spec = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.target_host, "localhost");
        assert!(!parsed.remote);
        assert!(!parsed.auto_start);
        let saved = serde_json::to_string(&Spec::default()).unwrap();
        let back: Spec = serde_json::from_str(&saved).unwrap();
        assert_eq!(back, Spec::default());
    }
}
