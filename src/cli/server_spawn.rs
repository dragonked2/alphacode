//! Server launch arguments validated against the same parser as the executable.
use std::{ffi::OsString, path::Path};

use clap::Parser;

use super::args::Args;

#[derive(Default)]
pub(crate) struct ServerSpawnArgs<'a> {
    pub provider: Option<&'a str>,
    pub model: Option<&'a str>,
    pub provider_profile: Option<&'a str>,
    pub socket: Option<&'a Path>,
    pub owner_pid: Option<u32>,
    pub idle_timeout_secs: Option<u64>,
    pub reload_helper: Option<(&'a Path, u32)>,
}

impl ServerSpawnArgs<'_> {
    pub fn argv(&self) -> Result<Vec<OsString>, clap::Error> {
        let mut argv = vec![OsString::from("serve")];
        for (flag, value) in [
            ("--provider", self.provider),
            ("--model", self.model),
            ("--provider-profile", self.provider_profile),
        ] {
            if let Some(value) = value {
                argv.extend([OsString::from(flag), OsString::from(value)]);
            }
        }
        if let Some(socket) = self.socket {
            argv.extend([OsString::from("--socket"), socket.as_os_str().to_owned()]);
        }
        if let Some(pid) = self.owner_pid {
            argv.extend([
                OsString::from("--temporary-server"),
                OsString::from("--owner-pid"),
                OsString::from(pid.to_string()),
            ]);
        }
        if let Some(timeout) = self.idle_timeout_secs {
            argv.extend([
                OsString::from("--temp-idle-timeout-secs"),
                OsString::from(timeout.to_string()),
            ]);
        }
        if let Some((binary, pid)) = self.reload_helper {
            argv.extend([
                OsString::from("--internal-reload-helper"),
                OsString::from("--reload-target"),
                binary.as_os_str().to_owned(),
                OsString::from("--parent-pid"),
                OsString::from(pid.to_string()),
            ]);
        }
        // Validate in production too: schema changes fail here with context,
        // before a detached child can fail invisibly during startup.
        Args::try_parse_from(std::iter::once(OsString::from("alphacode")).chain(argv.clone()))?;
        Ok(argv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::args::Command;

    #[test]
    fn every_server_launch_shape_round_trips_through_real_parser() {
        let socket = Path::new("runtime with spaces/server.sock");
        let binary = Path::new("install with spaces/alphacode");
        let cases = [
            ServerSpawnArgs::default(),
            ServerSpawnArgs {
                provider: Some("auto"),
                owner_pid: Some(123),
                ..Default::default()
            },
            ServerSpawnArgs {
                provider: Some("auto"),
                model: Some("model"),
                provider_profile: Some("profile"),
                owner_pid: Some(456),
                idle_timeout_secs: Some(2),
                ..Default::default()
            },
            ServerSpawnArgs {
                socket: Some(socket),
                ..Default::default()
            },
            ServerSpawnArgs {
                socket: Some(socket),
                reload_helper: Some((binary, 789)),
                ..Default::default()
            },
        ];
        for spec in cases {
            let argv = spec.argv().expect("valid server launch");
            let parsed =
                Args::try_parse_from(std::iter::once(OsString::from("alphacode")).chain(argv))
                    .expect("real CLI parses exact spawn argv");
            let Some(Command::Serve {
                temporary_server,
                owner_pid,
                temp_idle_timeout_secs,
                ..
            }) = parsed.command
            else {
                panic!("must launch serve")
            };
            assert_eq!(temporary_server, spec.owner_pid.is_some());
            assert_eq!(owner_pid, spec.owner_pid);
            assert_eq!(temp_idle_timeout_secs, spec.idle_timeout_secs);
            assert_eq!(parsed.socket.as_deref(), spec.socket.and_then(Path::to_str));
            assert_eq!(parsed.internal_reload_helper, spec.reload_helper.is_some());
        }
    }
}
