use super::{channel_from_process_name, port_from_fields};
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

type SocketTable = HashMap<u16, HashSet<PathBuf>>;

#[derive(Default)]
pub(super) struct Listeners(OnceCell<SocketTable>);

impl Listeners {
    // Chromium's Linux process title joins argv with spaces, losing quoting and
    // argument boundaries. Only trust a candidate confirmed by the same PID.
    pub(super) fn merged_port(
        &self,
        pid: u32,
        name: &OsStr,
        executable: Option<&Path>,
        title: &OsStr,
    ) -> Option<u16> {
        if channel_from_process_name(name).is_none()
            && !crate::is_vesktop_process_name(&name.to_string_lossy())
        {
            return None;
        }
        let args = title_arguments(title.as_bytes(), executable, name)?;
        let port = port_from_fields(args.split(|&byte| byte == b' '))?;
        self.owns(port, pid).then_some(port)
    }

    pub(super) fn owns(&self, port: u16, pid: u32) -> bool {
        let table = self.0.get_or_init(|| {
            fs::read_to_string("/proc/net/tcp")
                .map(|text| parse_listeners(&text))
                .unwrap_or_default()
        });
        let Some(sockets) = table.get(&port) else {
            return false;
        };
        fs::read_dir(format!("/proc/{pid}/fd")).is_ok_and(|fds| {
            fds.filter_map(Result::ok)
                .any(|fd| fs::read_link(fd.path()).is_ok_and(|target| sockets.contains(&target)))
        })
    }
}

fn title_arguments<'a>(
    title: &'a [u8],
    executable: Option<&Path>,
    name: &OsStr,
) -> Option<&'a [u8]> {
    // Prefer the exact path, which can contain spaces and non-UTF-8 bytes.
    if let Some(exe) = executable {
        let path = exe.as_os_str().as_bytes();
        let path = path.strip_suffix(b" (deleted)").unwrap_or(path);
        if let Some(args) = title
            .strip_prefix(path)
            .and_then(|rest| rest.strip_prefix(b" "))
        {
            return Some(args);
        }
    }
    // A sandbox may expose a different path to the process and the observer.
    let mut parts = title.splitn(2, |&byte| byte == b' ');
    let program = Path::new(OsStr::from_bytes(parts.next()?));
    if program.file_name()? != name || !(program.is_absolute() || program == Path::new(name)) {
        return None;
    }
    parts.next()
}

fn parse_listeners(table: &str) -> SocketTable {
    let mut listeners = SocketTable::new();
    for line in table.lines().skip(1) {
        let mut fields = line.split_ascii_whitespace();
        let Some((address, port)) = fields.nth(1).and_then(|s| s.split_once(':')) else {
            continue;
        };
        if !matches!(address, "00000000" | "0100007F") || fields.nth(1) != Some("0A") {
            continue;
        }
        if let (Ok(port), Some(inode)) = (u16::from_str_radix(port, 16), fields.nth(5)) {
            listeners
                .entry(port)
                .or_default()
                .insert(format!("socket:[{inode}]").into());
        }
    }
    listeners
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_titles_preserve_executable_boundaries_across_install_layouts() {
        for (name, path) in [
            ("Discord", "/opt/Discord/Discord"),
            ("discord-ptb", "/usr/bin/discord-ptb"),
            ("DiscordCanary", "/usr/share/DiscordCanary/DiscordCanary"),
            ("Discord", "/home/用户/My Apps/Discord"),
            ("vesktop", "/tmp/.mount_app/Vesktop/vesktop"),
            ("vesktop", "/app/bin/vesktop"),
            ("Discord", "/home/user/ --remote-debugging-port=1 /Discord"),
        ] {
            let title = format!("{path} --remote-debugging-port=9224 --url --");
            let args = title_arguments(title.as_bytes(), Some(Path::new(path)), OsStr::new(name));
            assert_eq!(args, Some(&b"--remote-debugging-port=9224 --url --"[..]));
        }
        let name = OsStr::new("vesktop");
        let title = b"/app/bin/vesktop --remote-debugging-port=9224";
        assert!(title_arguments(title, Some(Path::new("/host/vesktop")), name).is_some());
        assert!(title_arguments(title, None, name).is_some());
        assert!(title_arguments(b"/bin/other --remote-debugging-port=9224", None, name).is_none());
        assert!(title_arguments(b"", None, name).is_none());
    }

    #[test]
    fn only_local_ipv4_listeners_supply_socket_inodes() {
        let table = "header\n\
            0: 0100007F:2408 00000000:0000 0A q t r uid timeout 123\n\
            1: 00000000:2408 00000000:0000 0A q t r uid timeout 456\n\
            2: 0100007F:2408 00000000:0000 01 q t r uid timeout 789\n\
            3: 0100000A:2408 00000000:0000 0A q t r uid timeout 999\n\
            4: 0100007F:2408 truncated";
        let sockets = HashSet::from([PathBuf::from("socket:[123]"), PathBuf::from("socket:[456]")]);
        assert_eq!(parse_listeners(table), HashMap::from([(9224, sockets)]));
        assert!(parse_listeners("").is_empty());
    }
}
