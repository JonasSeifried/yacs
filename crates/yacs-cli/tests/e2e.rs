//! Runs the real `yacs` binary against a real relay on a random local port.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::mpsc;

use assert_cmd::cargo::cargo_bin_cmd;
use clap::Parser;
use tempfile::TempDir;
use yacs_server::{Config, SystemClock};

/// The space the env-configured commands use.
fn secret() -> String {
    space(7).to_secret()
}

fn space(n: u8) -> yacs_core::Pairing {
    yacs_core::Pairing::from_root(&[n; 32])
}

/// What `env_clear` must leave for `yacs` to run: without `SystemRoot`,
/// Windows can't open a socket (os error 10106). Nothing elsewhere.
fn os_env() -> impl Iterator<Item = (&'static str, std::ffi::OsString)> {
    ["SystemRoot"]
        .into_iter()
        .filter_map(|var| Some((var, std::env::var_os(var)?)))
}

/// A relay running on its own thread for the lifetime of the test.
struct Relay {
    url: String,
    _data: TempDir,
    /// Where `yacs join` saves, so tests never touch the real config.
    home: TempDir,
}

fn relay(extra: &[&str]) -> Relay {
    let data = TempDir::new().unwrap();
    let dir = data.path().to_str().unwrap().to_owned();
    let mut args = vec!["yacs-server", "--data-dir", &dir];
    args.extend_from_slice(extra);
    let config = Config::try_parse_from(args).unwrap().validate().unwrap();

    let (tx, rx) = mpsc::channel::<SocketAddr>();
    std::thread::spawn(move || {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            yacs_server::run(
                listener,
                config,
                Arc::new(SystemClock),
                std::future::pending(),
            )
            .await
            .unwrap();
        });
    });
    Relay {
        url: format!("http://{}", rx.recv().unwrap()),
        _data: data,
        home: TempDir::new().unwrap(),
    }
}

/// Configured through env vars, like a script would.
fn yacs(relay: &Relay, args: &[&str]) -> assert_cmd::Command {
    let mut cmd = saved(relay, args);
    cmd.env("YACS_SERVER", &relay.url)
        .env("YACS_SPACE", secret());
    cmd
}

/// Only what `yacs join` saved.
fn saved(relay: &Relay, args: &[&str]) -> assert_cmd::Command {
    let mut cmd = cargo_bin_cmd!("yacs");
    cmd.env_clear()
        .envs(os_env())
        .env("YACS_CONFIG", relay.home.path().join("cli.json"))
        .env("YACS_DEVICE_NAME", "e2e")
        .args(args);
    cmd
}

fn stdout(cmd: &mut assert_cmd::Command) -> String {
    String::from_utf8(cmd.assert().success().get_output().stdout.clone()).unwrap()
}

fn stderr_of_failure(cmd: &mut assert_cmd::Command) -> String {
    String::from_utf8(cmd.assert().failure().get_output().stderr.clone()).unwrap()
}

#[test]
fn text_round_trip_via_argument_and_stdin() {
    let relay = relay(&[]);
    yacs(&relay, &["send", "--text", "hello from the cli\n"])
        .assert()
        .success();
    assert_eq!(stdout(&mut yacs(&relay, &["recv"])), "hello from the cli\n");

    // The final newline of piped input is dropped, like `$(…)` does.
    yacs(&relay, &["send"])
        .write_stdin("piped\nlines\n")
        .assert()
        .success();
    assert_eq!(stdout(&mut yacs(&relay, &["recv"])), "piped\nlines");

    // Bytes that aren't text, like `tar cz … | yacs send`, go as a file.
    let gzip = [0x1f, 0x8b, 0x08, 0x00, 0xff];
    let sent = yacs(&relay, &["send"])
        .write_stdin(gzip)
        .assert()
        .success()
        .get_output()
        .stderr
        .clone();
    let sent = String::from_utf8(sent).unwrap();
    assert!(sent.starts_with("sent stdin.bin (5 B)"), "{sent}");
    let dir = TempDir::new().unwrap();
    yacs(&relay, &["recv", "-o", dir.path().to_str().unwrap()])
        .assert()
        .success();
    assert_eq!(std::fs::read(dir.path().join("stdin.bin")).unwrap(), gzip);
}

/// Piped bytes can't go in chunks: more than one clip takes fails before
/// anything is uploaded.
#[test]
fn piping_more_than_a_clip_takes_fails_early() {
    // 36 KB for content, once the relay's room for the envelope is taken off.
    let small = relay(&["--max-size", "100KB"]);
    let err = stderr_of_failure(yacs(&small, &["send"]).write_stdin(vec![0xff; 50_000]));
    assert!(err.contains("save it to a file"), "{err}");
    let err = stderr_of_failure(&mut yacs(&small, &["recv"]));
    assert!(err.contains("no clip"), "{err}");

    yacs(&small, &["send", "-"])
        .write_stdin(vec![0xff; 30_000])
        .assert()
        .success();

    // A free space's clips are smaller than the relay's: its plan counts.
    let free = relay(&["--public", "--free-max-size", "100KB"]);
    let err = stderr_of_failure(yacs(&free, &["send"]).write_stdin(vec![0xff; 150_000]));
    assert!(err.contains("save it to a file"), "{err}");
}

#[test]
fn sends_text_files_as_text_and_other_files_as_files() {
    let relay = relay(&[]);
    let dir = TempDir::new().unwrap();
    let key = dir.path().join("id_ed25519.pub");
    std::fs::write(&key, "ssh-ed25519 AAAAC3Nza me@server\n").unwrap();

    let sent = yacs(&relay, &["send", key.to_str().unwrap()])
        .assert()
        .success()
        .get_output()
        .stderr
        .clone();
    let sent = String::from_utf8(sent).unwrap();
    assert!(
        sent.starts_with("sent id_ed25519.pub (31 B), expires in 15m"),
        "{sent}"
    );
    assert_eq!(
        stdout(&mut yacs(&relay, &["recv"])),
        "ssh-ed25519 AAAAC3Nza me@server"
    );

    let binary = dir.path().join("data.bin");
    std::fs::write(&binary, [0, 159, 146, 150]).unwrap();
    yacs(&relay, &["send", binary.to_str().unwrap()])
        .assert()
        .success();
    // Piped stdout gets the bytes; a folder gets the file under its name.
    let piped = yacs(&relay, &["recv"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert_eq!(piped, [0, 159, 146, 150]);
    let out = dir.path().join("out");
    std::fs::create_dir(&out).unwrap();
    yacs(&relay, &["recv", "-o", out.to_str().unwrap()])
        .assert()
        .success();
    assert_eq!(
        std::fs::read(out.join("data.bin")).unwrap(),
        [0, 159, 146, 150]
    );
    let err = stderr_of_failure(&mut yacs(&relay, &["recv", "-o", out.to_str().unwrap()]));
    assert!(err.contains("already exists"), "{err}");

    // --as-file keeps a text file a file.
    yacs(&relay, &["send", "--as-file", key.to_str().unwrap()])
        .assert()
        .success();
    let as_file = dir.path().join("key-copy.pub");
    yacs(&relay, &["recv", "-o", as_file.to_str().unwrap()])
        .assert()
        .success();
    assert_eq!(
        std::fs::read_to_string(as_file).unwrap(),
        "ssh-ed25519 AAAAC3Nza me@server\n"
    );

    let err = stderr_of_failure(&mut yacs(&relay, &["send", "hello"]));
    assert!(err.contains("no such file: hello"), "{err}");
    assert!(err.contains("--text"), "{err}");
}

/// Another device can send several files of one name (from different
/// folders); none of them may replace another.
#[test]
fn files_of_the_same_name_are_all_kept() {
    let relay = relay(&[]);
    let file = |data: &[u8]| {
        yacs_core::ClipItem::File(yacs_core::File {
            name: "notes.txt".into(),
            mime: "text/plain".into(),
            data: data.to_vec(),
        })
    };
    let clip = yacs_core::Payload::Clip(yacs_core::Clip {
        created_at_ms: 0,
        device_name: "laptop".into(),
        items: vec![file(b"first"), file(b"second")],
    });
    let client = yacs_client::Client::new(&relay.url, None, space(7)).unwrap();
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(client.push(&clip, None))
        .unwrap();

    let dir = TempDir::new().unwrap();
    yacs(&relay, &["recv", "-o", dir.path().to_str().unwrap()])
        .assert()
        .success();
    assert_eq!(
        std::fs::read(dir.path().join("notes.txt")).unwrap(),
        b"first"
    );
    assert_eq!(
        std::fs::read(dir.path().join("notes (1).txt")).unwrap(),
        b"second"
    );
}

/// A folder arrives as that folder, small or in chunks.
#[test]
fn folders_arrive_as_folders() {
    let relay = relay(&[]);
    let dir = TempDir::new().unwrap();
    let site = dir.path().join("site");
    std::fs::create_dir_all(site.join("css")).unwrap();
    std::fs::write(site.join("index.html"), b"<p>hi</p>").unwrap();
    std::fs::write(site.join("css/a.css"), b"p{}").unwrap();
    std::fs::write(site.join(".DS_Store"), b"").unwrap();
    std::fs::create_dir_all(site.join("img/empty")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc", site.join("etc")).unwrap();

    let sent = yacs(&relay, &["send", site.to_str().unwrap()])
        .output()
        .unwrap();
    let sent = String::from_utf8_lossy(&sent.stderr);
    #[cfg(unix)]
    assert!(sent.starts_with("1 symbolic link isn't sent\n"), "{sent}");
    assert!(sent.contains("sent site (2 files, 12 B)"), "{sent}");
    let out = dir.path().join("small");
    std::fs::create_dir(&out).unwrap();
    yacs(&relay, &["recv", "-o", out.to_str().unwrap()])
        .assert()
        .success();
    assert_eq!(
        std::fs::read(out.join("site/index.html")).unwrap(),
        b"<p>hi</p>"
    );
    assert_eq!(std::fs::read(out.join("site/css/a.css")).unwrap(), b"p{}");
    assert!(!out.join("site/.DS_Store").exists());
    assert!(out.join("site/img/empty").is_dir());
    assert!(!out.join("site/etc").exists());

    // Over what goes into a clip itself (8 MiB): in chunks.
    let big: Vec<u8> = (0..9 * 1024 * 1024).map(|i: u32| (i % 251) as u8).collect();
    std::fs::write(site.join("css/big.bin"), &big).unwrap();
    let sent = yacs(&relay, &["send", site.to_str().unwrap()])
        .output()
        .unwrap();
    let sent = String::from_utf8_lossy(&sent.stderr);
    assert!(sent.contains("sent site (3 files, 9.4 MB)"), "{sent}");
    let out = dir.path().join("big");
    std::fs::create_dir(&out).unwrap();
    yacs(&relay, &["recv", "-o", out.to_str().unwrap()])
        .assert()
        .success();
    assert!(std::fs::read(out.join("site/css/big.bin")).unwrap() == big);
    assert_eq!(
        std::fs::read(out.join("site/index.html")).unwrap(),
        b"<p>hi</p>"
    );
    assert!(!out.join("site/css/big.bin.part").exists());
    assert!(out.join("site/img/empty").is_dir());

    // Without a folder to put it in, it says what the clip holds.
    let err = stderr_of_failure(&mut yacs(&relay, &["recv"]));
    assert!(err.contains("site/ (3 files, 9.4 MB)"), "{err}");

    // An empty folder on its own.
    let blank = dir.path().join("Blank");
    std::fs::create_dir(&blank).unwrap();
    yacs(&relay, &["send", blank.to_str().unwrap()])
        .assert()
        .success();
    let err = stderr_of_failure(&mut yacs(&relay, &["recv"]));
    assert!(err.contains("clip holds empty folders (Blank)"), "{err}");
    yacs(&relay, &["recv", "-o", out.to_str().unwrap()])
        .assert()
        .success();
    assert!(out.join("Blank").is_dir());
}

#[test]
fn history_list_recv_by_id_and_delete() {
    let relay = relay(&[]);
    yacs(&relay, &["send", "-t", "first"]).assert().success();
    yacs(&relay, &["send", "-t", "second", "--ttl", "1h"])
        .assert()
        .success();

    let list = stdout(&mut yacs(&relay, &["list"]));
    let ids: Vec<&str> = list
        .lines()
        .skip(1)
        .map(|l| l.split_whitespace().next().unwrap())
        .collect();
    assert_eq!(ids.len(), 2, "{list}");
    assert_eq!(stdout(&mut yacs(&relay, &["recv", ids[1]])), "first");

    yacs(&relay, &["delete", ids[1]]).assert().success();
    assert!(stderr_of_failure(&mut yacs(&relay, &["recv", ids[1]])).contains("no clip found"));
    assert!(stderr_of_failure(&mut yacs(&relay, &["delete", ids[1]])).contains("no clip with id"));

    yacs(&relay, &["clear"]).assert().success();
    assert!(stderr_of_failure(&mut yacs(&relay, &["recv"])).contains("no clip found"));
}

#[test]
fn image_round_trip_needs_output_file() {
    let relay = relay(&[]);
    let dir = TempDir::new().unwrap();
    let png = dir.path().join("in.png");
    let bytes = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 255, 7];
    std::fs::write(&png, bytes).unwrap();

    yacs(&relay, &["send", png.to_str().unwrap()])
        .assert()
        .success();
    assert!(stderr_of_failure(&mut yacs(&relay, &["recv"])).contains("use --output"));

    let out = dir.path().join("out.png");
    yacs(&relay, &["recv", "-o", out.to_str().unwrap()])
        .assert()
        .success();
    assert_eq!(std::fs::read(out).unwrap(), bytes);
}

#[test]
fn another_space_cannot_read_and_sees_its_own_empty_channel() {
    let relay = relay(&[]);
    yacs(&relay, &["send", "-t", "secret"]).assert().success();
    let err = stderr_of_failure(yacs(&relay, &["recv"]).env("YACS_SPACE", space(8).to_secret()));
    assert!(err.contains("no clip found"), "{err}");
}

#[test]
fn access_token_is_sent_and_enforced() {
    let relay = relay(&["--access-token", "s3cret"]);
    let err = stderr_of_failure(&mut yacs(&relay, &["send", "-t", "x"]));
    assert!(err.contains("account key"), "{err}");
    yacs(&relay, &["send", "-t", "x"])
        .env("YACS_TOKEN", "s3cret")
        .assert()
        .success();
}

/// Big files go in chunks, and neither side holds them in memory.
/// The file isn't held here as a whole either, just to keep the test light.
#[test]
fn big_files_stream_through_the_relay() {
    const BLOCKS: usize = 200;
    let relay = relay(&[]);
    // A saved space, as on a server.
    saved(&relay, &["join"])
        .write_stdin(invite_link(&relay, None))
        .assert()
        .success();
    let dir = TempDir::new().unwrap();
    let big = dir.path().join("disk.img");
    // 1 MiB blocks that differ, so misplaced chunks would show.
    let block = |i: usize| -> Vec<u8> {
        let mut block: Vec<u8> = (0..1024 * 1024).map(|j: u32| (j % 253) as u8).collect();
        block[0] = i as u8;
        block
    };
    let mut file = std::fs::File::create(&big).unwrap();
    for i in 0..BLOCKS {
        std::io::Write::write_all(&mut file, &block(i)).unwrap();
    }
    drop(file);

    let sent = measured(&relay, &["send", big.to_str().unwrap()]);
    assert!(sent.starts_with("sent disk.img (209.7 MB)"), "{sent}");

    let list = stdout(&mut saved(&relay, &["list"]));
    assert!(list.contains("209.7 MB"), "{list}");

    let out = dir.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let received = measured(&relay, &["recv", "-o", out.to_str().unwrap()]);
    assert!(received.contains("saved"), "{received}");
    let mut got = std::fs::File::open(out.join("disk.img")).unwrap();
    let mut buf = vec![0; 1024 * 1024];
    for i in 0..BLOCKS {
        std::io::Read::read_exact(&mut got, &mut buf).unwrap();
        assert!(buf == block(i), "block {i} differs");
    }
    assert_eq!(std::io::Read::read(&mut got, &mut buf).unwrap(), 0);
    assert!(!out.join("disk.img.part").exists());

    // Piped, as with small files; counted, not kept.
    let mut recv = std::process::Command::new(env!("CARGO_BIN_EXE_yacs"))
        .env_clear()
        .envs(os_env())
        .env("YACS_CONFIG", relay.home.path().join("cli.json"))
        .arg("recv")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let piped = std::io::copy(&mut recv.stdout.take().unwrap(), &mut std::io::sink()).unwrap();
    assert!(recv.wait().unwrap().success());
    assert_eq!(piped, (BLOCKS * 1024 * 1024) as u64);
}

/// Runs `yacs` with the saved space, checks it succeeded and peaked below
/// 50 MiB of memory, and returns its stderr.
fn measured(relay: &Relay, args: &[&str]) -> String {
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_yacs"))
        .env_clear()
        .envs(os_env())
        .env("YACS_CONFIG", relay.home.path().join("cli.json"))
        .env("YACS_DEVICE_NAME", "e2e")
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut stderr, &mut text).unwrap();
        text
    });
    let (succeeded, peak) = wait_measured(child);
    let stderr = reader.join().unwrap();
    assert!(succeeded, "{args:?} failed: {stderr}");
    if let Some(peak) = peak {
        assert!(peak < 50 << 20, "{args:?} peaked at {} MiB", peak >> 20);
    }
    stderr
}

/// Waits for `child`: whether it succeeded, and its peak memory in bytes.
///
/// Not `ru_maxrss` here: Linux carries the parent's peak over into it at
/// `exec`, and this test process runs the relay. `VmHWM` starts fresh with
/// the new program; it's sampled until the child exits.
#[cfg(target_os = "linux")]
fn wait_measured(mut child: std::process::Child) -> (bool, Option<u64>) {
    let path = format!("/proc/{}/status", child.id());
    let mut peak = 0;
    loop {
        let hwm = std::fs::read_to_string(&path).ok().and_then(|status| {
            let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:"))?;
            line.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()
        });
        peak = peak.max(hwm.unwrap_or(0) * 1024);
        if let Some(status) = child.try_wait().unwrap() {
            return (status.success(), Some(peak));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// `wait4` reaps the child itself: its rusage is the point.
#[cfg(target_os = "macos")]
#[allow(clippy::zombie_processes)]
fn wait_measured(child: std::process::Child) -> (bool, Option<u64>) {
    let pid = child.id() as libc::pid_t;
    let mut status = 0;
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::wait4(pid, &mut status, 0, &mut usage) }, pid);
    let succeeded = libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0;
    // Bytes on macOS.
    (succeeded, Some(usage.ru_maxrss as u64))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn wait_measured(mut child: std::process::Child) -> (bool, Option<u64>) {
    (child.wait().unwrap().success(), None)
}

#[test]
fn info_shows_server_limits() {
    let relay = relay(&["--max-ttl", "7d"]);
    let info = stdout(&mut yacs(&relay, &["info"]));
    assert!(
        info.contains(&format!("relay        {} (", relay.url)),
        "{info}"
    );
    assert!(info.contains("default ttl  15m"), "{info}");
    assert!(info.contains("max ttl      7d"), "{info}");
    assert!(info.contains("history      50 clips"), "{info}");
    assert!(
        info.contains("big files    yes, in chunks of 4.2 MB"),
        "{info}"
    );
}

#[test]
fn a_space_on_a_public_relay_gets_the_free_plan() {
    let relay = relay(&["--public", "--free-max-size", "1KB"]);
    let err = saved(&relay, &["space", "new"])
        .env("YACS_RELAY", &relay.url)
        .assert()
        .success()
        .get_output()
        .stderr
        .clone();
    let err = String::from_utf8(err).unwrap();
    assert!(err.contains("free plan"), "{err}");

    let info = stdout(&mut saved(&relay, &["info"]));
    assert!(info.contains("plan         free"), "{info}");
    assert!(info.contains("max ttl      1h"), "{info}");
    assert!(info.contains("max clip     1.0 KB"), "{info}");
    assert!(
        info.contains("transfer     0 B of 500.0 MB today"),
        "{info}"
    );

    let err = stderr_of_failure(&mut saved(&relay, &["send", "-t", &"x".repeat(2000)]));
    assert!(
        err.contains("too large for this space: at most 1.0 kB"),
        "{err}"
    );
    let sent = saved(&relay, &["send", "-t", "small", "--ttl", "24h"])
        .assert()
        .success()
        .get_output()
        .stderr
        .clone();
    let sent = String::from_utf8(sent).unwrap();
    assert!(sent.contains("expires in 1h"), "{sent}");
}

#[test]
fn not_in_a_space_is_a_clear_error() {
    let relay = relay(&[]);
    let err = stderr_of_failure(saved(&relay, &["list"]).env("YACS_SPACE", secret()));
    assert!(err.contains("not in a space: run `yacs join`"), "{err}");
    let err = stderr_of_failure(saved(&relay, &["list"]).env("YACS_PHRASE", "a b c"));
    assert!(err.contains("YACS_PHRASE is no longer used"), "{err}");
    let err = stderr_of_failure(yacs(&relay, &["list"]).env("YACS_SPACE", "tundra velvet"));
    assert!(err.contains("yacs space export"), "{err}");
}

/// What the desktop's "Copy link" gives you.
fn invite_link(relay: &Relay, token: Option<&str>) -> String {
    let token = token.map(|t| format!("&token={t}")).unwrap_or_default();
    format!("{}/#pair={}{token}&name=Server+room", relay.url, secret())
}

#[test]
fn joins_with_a_link_and_remembers_it() {
    let relay = relay(&["--access-token", "s3cret"]);
    let err = stderr_of_failure(saved(&relay, &["join"]).write_stdin(invite_link(&relay, None)));
    assert!(err.contains("account key"), "{err}");
    assert!(!relay.home.path().join("cli.json").exists());
    let err = stderr_of_failure(&mut saved(&relay, &["join", "tundra", "velvet", "anchor"]));
    assert!(err.contains("isn't an invite link"), "{err}");

    let out = saved(&relay, &["pair"])
        .write_stdin(format!("{}\n", invite_link(&relay, Some("s3cret"))))
        .assert()
        .success()
        .get_output()
        .stderr
        .clone();
    let out = String::from_utf8(out).unwrap();
    assert!(
        out.contains(&format!("Joined \"Server room\" on {}", relay.url)),
        "{out}"
    );

    // No flags or env from here on, and the same channel as the link.
    saved(&relay, &["send", "-t", "from the server"])
        .assert()
        .success();
    assert_eq!(
        stdout(yacs(&relay, &["recv"]).env("YACS_TOKEN", "s3cret")),
        "from the server"
    );
    let spaces = stdout(&mut saved(&relay, &["spaces"]));
    assert!(
        spaces.starts_with(&format!("* Server room\t{}\t", relay.url)),
        "{spaces}"
    );
    assert_eq!(spaces.lines().count(), 1);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(relay.home.path().join("cli.json")).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }

    saved(&relay, &["leave"]).assert().success();
    assert!(!relay.home.path().join("cli.json").exists());
    let err = stderr_of_failure(&mut saved(&relay, &["list"]));
    assert!(err.contains("not in a space"), "{err}");
}

/// Joining again, as the error says to, keeps what's left of the old file.
#[test]
fn joining_over_a_damaged_file_keeps_it_aside() {
    let relay = relay(&[]);
    let config = relay.home.path().join("cli.json");
    std::fs::write(&config, "garbage").unwrap();
    let err = stderr_of_failure(&mut saved(&relay, &["list"]));
    assert!(err.contains("is damaged"), "{err}");

    let out = saved(&relay, &["join"])
        .write_stdin(invite_link(&relay, None))
        .assert()
        .success()
        .get_output()
        .stderr
        .clone();
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("cli.json.corrupt-"), "{out}");
    let aside: Vec<_> = std::fs::read_dir(relay.home.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.to_string_lossy().contains("cli.json.corrupt-"))
        .collect();
    assert_eq!(aside.len(), 1, "{aside:?}");
    assert_eq!(std::fs::read_to_string(&aside[0]).unwrap(), "garbage");
    saved(&relay, &["send", "-t", "joined again"])
        .assert()
        .success();
}

/// A file that can't be read at all may be fine: joining stops instead of
/// moving it aside or writing over it.
#[test]
fn joining_over_an_unreadable_file_leaves_it_alone() {
    let relay = relay(&[]);
    let config = relay.home.path().join("cli.json");
    // Reading a dir fails on every platform.
    std::fs::create_dir(&config).unwrap();
    let err = stderr_of_failure(saved(&relay, &["join"]).write_stdin(invite_link(&relay, None)));
    assert!(err.contains("cli.json"), "{err}");
    assert!(config.is_dir());
    let aside = std::fs::read_dir(relay.home.path())
        .unwrap()
        .filter(|e| {
            let name = e.as_ref().unwrap().file_name();
            name.to_string_lossy().contains("cli.json.corrupt-")
        })
        .count();
    assert_eq!(aside, 0);
}

#[test]
fn starts_a_space_and_invites_another_machine() {
    let relay = relay(&[]);
    saved(&relay, &["space", "new", "--name", "Lab"])
        .env("YACS_SERVER", format!("{}/", relay.url))
        .assert()
        .success();
    saved(&relay, &["send", "-t", "hi"]).assert().success();

    let link = stdout(&mut saved(&relay, &["invite"]));
    assert!(
        link.starts_with(&format!("{}/#join=v2.", relay.url)),
        "{link}"
    );
    let other = TempDir::new().unwrap();
    let on_other = |args: &[&str]| {
        let mut cmd = saved(&relay, args);
        cmd.env("YACS_CONFIG", other.path().join("cli.json"));
        cmd
    };
    let joined = on_other(&["join"])
        .write_stdin(link.clone())
        .assert()
        .success()
        .get_output()
        .stderr
        .clone();
    let joined = String::from_utf8(joined).unwrap();
    assert!(joined.contains("Joined \"Lab\""), "{joined}");
    assert!(joined.contains("invited by e2e"), "{joined}");
    assert_eq!(stdout(&mut on_other(&["recv"])), "hi");

    // Once only.
    let third = TempDir::new().unwrap();
    let err = stderr_of_failure(
        saved(&relay, &["join"])
            .env("YACS_CONFIG", third.path().join("cli.json"))
            .write_stdin(link),
    );
    assert!(err.contains("already used or has expired"), "{err}");

    // Names are each machine's own.
    on_other(&["space", "rename", "  The lab "])
        .assert()
        .success();
    assert!(stdout(&mut on_other(&["spaces"])).starts_with("* The lab\t"));
    assert!(stdout(&mut saved(&relay, &["spaces"])).starts_with("* Lab\t"));
    let err = stderr_of_failure(&mut on_other(&["space", "rename", " "]));
    assert!(err.contains("can't be empty"), "{err}");

    // An exported space works from the environment alone, under the relay's
    // new name and the old one.
    let exported = stdout(&mut saved(&relay, &["space", "export"]));
    for var in ["YACS_RELAY", "YACS_SERVER"] {
        let mut script = cargo_bin_cmd!("yacs");
        script
            .env_clear()
            .envs(os_env())
            .env("YACS_CONFIG", other.path().join("none.json"))
            .env(var, &relay.url)
            .env("YACS_SPACE", exported.trim())
            .arg("recv");
        assert_eq!(stdout(&mut script), "hi", "{var}");
    }
}

/// On relays from 0.5.0 the key stays with the machine that has it: the
/// space is registered, so the invited one needs none.
#[test]
fn invites_leave_the_account_key_at_home() {
    let relay = relay(&["--access-token", "s3cret"]);
    saved(&relay, &["space", "new"])
        .env("YACS_RELAY", &relay.url)
        .env("YACS_TOKEN", "s3cret")
        .assert()
        .success();
    saved(&relay, &["send", "-t", "hi"]).assert().success();
    let link = stdout(&mut saved(&relay, &["invite"]));

    let other = TempDir::new().unwrap();
    let config = other.path().join("cli.json");
    saved(&relay, &["join"])
        .env("YACS_CONFIG", &config)
        .write_stdin(link)
        .assert()
        .success();
    let saved_there = std::fs::read_to_string(&config).unwrap();
    assert!(!saved_there.contains("s3cret"), "{saved_there}");
    let got = stdout(saved(&relay, &["recv"]).env("YACS_CONFIG", &config));
    assert_eq!(got, "hi");
}

#[test]
fn saved_token_only_goes_to_its_own_relay() {
    let relay = relay(&["--access-token", "s3cret"]);
    saved(&relay, &["join"])
        .write_stdin(invite_link(&relay, Some("s3cret")))
        .assert()
        .success();
    let other = self::relay(&["--access-token", "s3cret"]);
    let err = stderr_of_failure(
        saved(&relay, &["list"])
            .env("YACS_SERVER", &other.url)
            .env("YACS_SPACE", secret()),
    );
    assert!(err.contains("account key"), "{err}");
    let err = stderr_of_failure(saved(&relay, &["list"]).env("YACS_SERVER", &other.url));
    assert!(err.contains("not "), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn client_hears_about_new_clips_right_away() {
    use yacs_core::api::ChannelEvent;
    use yacs_core::{ClipItem, Payload};

    let relay = relay(&[]);
    let client = yacs_client::Client::new(&relay.url, None, space(7)).unwrap();
    let mut events = client.events().await.unwrap();

    let mut send = yacs(&relay, &["send", "-t", "live"]);
    tokio::task::spawn_blocking(move || send.assert().success())
        .await
        .unwrap();

    let Some(ChannelEvent::Added { clip }) = events.next().await.unwrap() else {
        panic!("expected an added clip");
    };
    let (_, Payload::Clip(received)) = client.get(&clip.id).await.unwrap().unwrap();
    assert_eq!(received.items, [ClipItem::Text("live".into())]);
}

/// `yacs invite --code` in the background: returns it and a reader for the
/// codes it prints, one per line.
fn invite_with_codes(
    relay: &Relay,
) -> (
    std::process::Child,
    std::io::Lines<std::io::BufReader<std::process::ChildStdout>>,
) {
    use std::io::BufRead;
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_yacs"))
        .env_clear()
        .envs(os_env())
        .env("YACS_CONFIG", relay.home.path().join("cli.json"))
        .env("YACS_DEVICE_NAME", "inviter")
        .args(["invite", "--code"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
    (child, lines)
}

#[test]
fn joins_by_typing_a_code() {
    let relay = relay(&["--access-token", "s3cret"]);
    saved(&relay, &["space", "new", "--name", "Lab"])
        .env("YACS_SERVER", &relay.url)
        .env("YACS_TOKEN", "s3cret")
        .assert()
        .success();
    saved(&relay, &["send", "-t", "typed"]).assert().success();

    let (inviter, mut codes) = invite_with_codes(&relay);
    let code = codes.next().unwrap().unwrap();
    assert!(code.split('-').count() == 3, "{code}");

    // As arguments, with spaces instead of dashes.
    let other = TempDir::new().unwrap();
    let typed = code.replace('-', " ").to_uppercase();
    let mut args = vec!["join"];
    args.extend(typed.split(' '));
    let joined = saved(&relay, &args)
        .env("YACS_CONFIG", other.path().join("cli.json"))
        .env("YACS_SERVER", &relay.url)
        .assert()
        .success()
        .get_output()
        .stderr
        .clone();
    let joined = String::from_utf8(joined).unwrap();
    assert!(joined.contains("Joined \"Lab\""), "{joined}");
    assert!(joined.contains("invited by inviter"), "{joined}");

    // The inviter is done, and the other machine got the token too.
    let out = inviter.wait_with_output().unwrap();
    assert!(out.status.success());
    let said = String::from_utf8(out.stderr).unwrap();
    assert!(said.contains("e2e joined \"Lab\""), "{said}");
    let mut recv = saved(&relay, &["recv"]);
    recv.env("YACS_CONFIG", other.path().join("cli.json"));
    assert_eq!(stdout(&mut recv), "typed");
}

#[test]
fn a_wrong_code_is_used_up_and_replaced() {
    let relay = relay(&[]);
    saved(&relay, &["space", "new"])
        .env("YACS_SERVER", &relay.url)
        .assert()
        .success();
    let (mut inviter, mut codes) = invite_with_codes(&relay);
    let code = codes.next().unwrap().unwrap();
    let nameplate = code.split('-').next().unwrap();
    let wrong = format!("{nameplate}-acid-acorn");
    let wrong = if wrong == code {
        format!("{nameplate}-acid-acre")
    } else {
        wrong
    };

    let other = TempDir::new().unwrap();
    let join = |input: String| {
        let mut cmd = saved(&relay, &["join"]);
        cmd.env("YACS_CONFIG", other.path().join("cli.json"))
            .env("YACS_SERVER", &relay.url)
            .write_stdin(input);
        cmd
    };
    let err = stderr_of_failure(&mut join(wrong));
    assert!(err.contains("didn't work"), "{err}");
    // The right words are no good anymore either: that code is gone, and
    // its number isn't handed out again for a while.
    let err = stderr_of_failure(&mut join(code.clone()));
    assert!(err.contains("no code like that"), "{err}");

    let fresh = codes.next().unwrap().unwrap();
    assert_ne!(fresh, code);
    join(fresh).assert().success();
    assert!(inviter.wait().unwrap().success());

    let err = stderr_of_failure(&mut join("7-notaword-acid".into()));
    assert!(err.contains("isn't an invite code"), "{err}");
}

#[test]
fn several_spaces_side_by_side() {
    let relay = relay(&[]);
    for name in ["Home", "Work"] {
        saved(&relay, &["space", "new", "--name", name])
            .env("YACS_RELAY", &relay.url)
            .assert()
            .success();
    }
    let spaces = stdout(&mut saved(&relay, &["spaces"]));
    let lines: Vec<_> = spaces.lines().collect();
    assert_eq!(lines.len(), 2, "{spaces}");
    assert!(lines[0].starts_with("* Home\t"), "{spaces}");
    assert!(lines[1].starts_with("  Work\t"), "{spaces}");

    // `--space` picks one by name (any case); the first is the default.
    saved(&relay, &["send", "-t", "for work", "--space", "work"])
        .assert()
        .success();
    assert_eq!(stdout(&mut saved(&relay, &["list"])), "");
    assert_eq!(
        stdout(&mut saved(&relay, &["recv", "--space", "Work"])),
        "for work"
    );
    // Or by the start of its id.
    let id = lines[1].rsplit('\t').next().unwrap();
    assert_eq!(
        stdout(&mut saved(&relay, &["recv", "--space", &id[..6]])),
        "for work"
    );

    let err = stderr_of_failure(&mut saved(&relay, &["list", "--space", "Nope"]));
    assert!(err.contains("no space called \"Nope\""), "{err}");
    let err =
        stderr_of_failure(saved(&relay, &["list", "--space", "Work"]).env("YACS_SPACE", secret()));
    assert!(err.contains("cannot be used with"), "{err}");

    // Two spaces of one name: pick by id.
    saved(&relay, &["space", "new", "--name", "Work"])
        .env("YACS_RELAY", &relay.url)
        .assert()
        .success();
    let err = stderr_of_failure(&mut saved(&relay, &["list", "--space", "Work"]));
    assert!(
        err.contains("more than one space is called \"Work\""),
        "{err}"
    );
    assert!(err.contains(&id[..8]), "{err}");

    // Leaving needs to know which.
    let err = stderr_of_failure(&mut saved(&relay, &["leave"]));
    assert!(err.contains("--space"), "{err}");
    saved(&relay, &["leave", "--space", &id[..8]])
        .assert()
        .success();
    let spaces = stdout(&mut saved(&relay, &["spaces"]));
    assert_eq!(spaces.lines().count(), 2, "{spaces}");
    assert!(!spaces.contains(&id[..8]), "{spaces}");
    saved(&relay, &["space", "rename", "--space", "work", "Lab"])
        .assert()
        .success();
    assert!(stdout(&mut saved(&relay, &["spaces"])).contains("  Lab\t"));
}

/// Joining a space this machine is in already updates it, where it is.
#[test]
fn joining_a_space_again_keeps_the_others() {
    let relay = relay(&[]);
    saved(&relay, &["space", "new"])
        .env("YACS_RELAY", &relay.url)
        .assert()
        .success();
    for _ in 0..2 {
        let out = saved(&relay, &["join"])
            .write_stdin(invite_link(&relay, None))
            .assert()
            .success()
            .get_output()
            .stderr
            .clone();
        assert!(!String::from_utf8(out).unwrap().contains("replaces"));
    }
    let spaces = stdout(&mut saved(&relay, &["spaces"]));
    let lines: Vec<_> = spaces.lines().collect();
    assert_eq!(lines.len(), 2, "{spaces}");
    assert!(lines[0].starts_with("* My devices\t"), "{spaces}");
    assert!(lines[1].starts_with("  Server room\t"), "{spaces}");
}

/// `yacs fetch` needs nothing but the link.
fn fetch(relay: &Relay, args: &[&str]) -> assert_cmd::Command {
    let mut cmd = cargo_bin_cmd!("yacs");
    cmd.env_clear()
        .envs(os_env())
        .env("YACS_CONFIG", relay.home.path().join("nothing.json"))
        .arg("fetch")
        .args(args);
    cmd
}

#[test]
fn shares_text_by_link_once() {
    let relay = relay(&[]);
    let mut share = yacs(
        &relay,
        &[
            "share",
            "--text",
            "for a friend\n",
            "--device-name",
            "Alex",
            "--downloads",
            "1",
        ],
    );
    let output = share.assert().success().get_output().clone();
    let link = String::from_utf8(output.stdout).unwrap();
    let link = link.trim();
    assert!(
        link.starts_with(&format!("{}/#drop=v1.", relay.url)),
        "{link}"
    );
    let terms = String::from_utf8(output.stderr).unwrap();
    assert!(
        terms.contains("can be opened once, until tomorrow"),
        "{terms}"
    );
    assert!(terms.contains("(for another 24 h)"), "{terms}");

    // The space's devices see it; its clips don't hold it.
    // With the size of the text, not the relay's encrypted one, said once.
    let links = stdout(&mut yacs(&relay, &["links"]));
    assert!(
        links.starts_with("text  1 of 1 left, 13 B  until"),
        "{links}"
    );
    assert!(links.contains(link), "{links}");
    assert_eq!(stdout(&mut yacs(&relay, &["list"])), "");

    // Joining it explains what it is instead.
    let err = stderr_of_failure(&mut saved(&relay, &["join", link]));
    assert!(
        err.contains("not an invite") && err.contains("yacs fetch"),
        "{err}"
    );

    // Before anything downloads, it says what it is and who sent it.
    let fetched = fetch(&relay, &[link])
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(String::from_utf8(fetched.stdout).unwrap(), "for a friend\n");
    let said = String::from_utf8(fetched.stderr).unwrap();
    assert!(
        said.contains("Alex sent you a text · 13 characters"),
        "{said}"
    );
    // A lost connection may fetch it again right away, but not twice.
    assert_eq!(stdout(&mut fetch(&relay, &[link])), "for a friend\n");
    let err = stderr_of_failure(&mut fetch(&relay, &[link]));
    assert!(err.contains("This link was used up."), "{err}");
    // Its space sees it was opened.
    let links = stdout(&mut yacs(&relay, &["links"]));
    assert!(links.contains("opened today"), "{links}");
    let links = stderr_of_failure(&mut yacs(&relay, &["links", "stop", link]));
    assert!(links.contains("no open link"), "{links}");

    let err = stderr_of_failure(&mut fetch(&relay, &["https://example.com/#join=v2.x"]));
    assert!(err.contains("isn't a link"), "{err}");
}

#[test]
fn shares_a_big_file_for_two_downloads() {
    let relay = relay(&[]);
    let dir = TempDir::new().unwrap();
    let big = dir.path().join("video.mp4");
    let data: Vec<u8> = (0..12_000_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&big, &data).unwrap();

    let mut share = yacs(
        &relay,
        &["share", big.to_str().unwrap(), "--downloads", "2"],
    );
    let link = stdout(&mut share);
    let link = link.trim();
    for n in 0..2 {
        let out = dir.path().join(format!("out{n}"));
        std::fs::create_dir(&out).unwrap();
        fetch(&relay, &[link, "-o", out.to_str().unwrap()])
            .assert()
            .success();
        assert!(
            std::fs::read(out.join("video.mp4")).unwrap() == data,
            "download {n}"
        );
    }
    let out = dir.path().join("out2");
    std::fs::create_dir(&out).unwrap();
    let err = stderr_of_failure(&mut fetch(&relay, &[link, "-o", out.to_str().unwrap()]));
    assert!(err.contains("This link was used up."), "{err}");
}

#[test]
fn fetch_saves_into_a_folder_it_makes() {
    let relay = relay(&[]);
    let dir = TempDir::new().unwrap();
    let share = |path: &std::path::Path, extra: &[&str]| {
        let mut args = vec!["share", path.to_str().unwrap(), "--downloads", "2"];
        args.extend_from_slice(extra);
        stdout(&mut yacs(&relay, &args)).trim().to_owned()
    };
    let notes = dir.path().join("notes.md");
    std::fs::write(&notes, "# notes\n").unwrap();
    let file = share(&notes, &["-f"]);
    let photos = dir.path().join("photos");
    std::fs::create_dir(&photos).unwrap();
    std::fs::write(photos.join("a.txt"), "a").unwrap();
    let folder = share(&photos, &[]);
    let png = [&[0x89, b'P', b'N', b'G'][..], b"not really"].concat();
    let pic = dir.path().join("pic.png");
    std::fs::write(&pic, &png).unwrap();
    let image = share(&pic, &[]);
    let text = stdout(&mut yacs(
        &relay,
        &["share", "-t", "hello", "--downloads", "2"],
    ));
    let text = text.trim();

    // What would stop it stops it before an open is used up: not over a
    // file, nor in one.
    let taken = dir.path().join("taken");
    std::fs::write(&taken, "mine").unwrap();
    for out in [taken.clone(), taken.join("sub")] {
        let err = stderr_of_failure(&mut fetch(&relay, &[text, "-o", out.to_str().unwrap()]));
        assert!(
            err.contains("isn't a folder") || err.contains("making"),
            "{err}"
        );
    }
    assert_eq!(std::fs::read_to_string(&taken).unwrap(), "mine");
    let links = stdout(&mut yacs(&relay, &["links"]));
    assert!(
        links.lines().any(|l| l.starts_with("text  2 of 2 left")),
        "{links}"
    );

    // A folder that isn't there yet is made, and what it holds goes inside,
    // next to what's there, never over or into it.
    let out = dir.path().join("out/links");
    let path = out.to_str().unwrap();
    for link in [file.as_str(), &folder, &image, text] {
        for _ in 0..2 {
            fetch(&relay, &[link, "-o", path]).assert().success();
        }
    }
    let read = |name: &str| std::fs::read(out.join(name)).unwrap();
    assert_eq!(read("notes.md"), b"# notes\n");
    assert_eq!(read("notes (1).md"), b"# notes\n");
    assert_eq!(read("photos/a.txt"), b"a");
    assert_eq!(read("photos (1)/a.txt"), b"a");
    assert_eq!(read("image.png"), png);
    assert_eq!(read("image (1).png"), png);
    assert_eq!(read("text.txt"), b"hello");
    assert_eq!(read("text (1).txt"), b"hello");
    let mut names: Vec<_> = std::fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names.len(), 8, "{names:?}");

    // Without -o, an image goes to a piped stdout.
    let image = share(&pic, &[]);
    let piped = fetch(&relay, &[&image]).assert().success();
    assert_eq!(piped.get_output().stdout, png);
}

#[test]
fn stops_a_link() {
    let relay = relay(&[]);
    let link = stdout(&mut yacs(&relay, &["share", "-t", "oops"]));
    let link = link.trim();
    yacs(&relay, &["links", "stop", link]).assert().success();
    let err = stderr_of_failure(&mut fetch(&relay, &[link]));
    assert!(err.contains("The sender stopped this link."), "{err}");
    let links = String::from_utf8(
        yacs(&relay, &["links"])
            .assert()
            .success()
            .get_output()
            .stderr
            .clone(),
    )
    .unwrap();
    assert!(links.contains("no open links"), "{links}");
    // As before `links stop`.
    let link = stdout(&mut yacs(&relay, &["share", "-t", "oops again"]));
    yacs(&relay, &["unshare", link.trim()]).assert().success();
}

#[test]
fn free_spaces_make_no_links_by_default() {
    let relay = relay(&["--public"]);
    let err = stderr_of_failure(&mut yacs(&relay, &["share", "-t", "hi"]));
    assert!(
        err.contains("links aren't available in this space yet")
            && err.contains("yacs space upgrade"),
        "{err}"
    );
}

#[test]
fn the_owner_makes_a_premium_key_that_upgrades_a_space() {
    let relay = relay(&["--public", "--access-token", "s3cret"]);
    let admin = |args: &[&str]| {
        let mut cmd = saved(&relay, args);
        cmd.env("YACS_RELAY", &relay.url)
            .env("YACS_TOKEN", "s3cret");
        cmd
    };
    let key = stdout(&mut admin(&[
        "admin", "key", "new", "--spaces", "1", "--note", "Anna",
    ]));
    let key = key.trim().to_owned();
    assert!(yacs_core::is_premium_key(&key), "{key}");
    let listed = stdout(&mut admin(&["admin", "keys"]));
    assert!(listed.contains("0/1 spaces  no end"), "{listed}");
    assert!(listed.contains("Anna"), "{listed}");

    // A premium key is no account key.
    let err =
        stderr_of_failure(yacs(&relay, &["info", "--account-key", &key]).env("YACS_TOKEN", &key));
    assert!(err.contains("premium key"), "{err}");

    yacs(&relay, &["info"]).assert().success();
    yacs(&relay, &["space", "upgrade"])
        .env("YACS_PREMIUM_KEY", &key)
        .assert()
        .success();
    let info = stdout(&mut yacs(&relay, &["info"]));
    assert!(info.contains("plan         premium"), "{info}");
    let status = stdout(yacs(&relay, &["premium"]).env("YACS_PREMIUM_KEY", &key));
    let id = space(7).channel_id.space_id();
    assert!(status.contains(&id), "{status}");

    let id = listed.split_whitespace().next().unwrap();
    admin(&["admin", "key", "revoke", id]).assert().success();
    let info = stdout(&mut yacs(&relay, &["info"]));
    assert!(info.contains("plan         free"), "{info}");
    let err = stderr_of_failure(yacs(&relay, &["admin", "keys"]).env("YACS_TOKEN", "wrong"));
    assert!(err.contains("account key"), "{err}");
}
