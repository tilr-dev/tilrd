//! Use cases: picking up a new executable without closing any shell.

mod common;

use common::*;

#[test]
fn warm_executable_process_fixture() {
    if std::env::var_os("TILR_WARM_PROCESS_FIXTURE").is_none() {
        return;
    }
    let exe = std::env::temp_dir().join("installed");
    link_executable(&exe);
    std::fs::remove_file(exe).unwrap();
}

#[test]
fn warm_executables_do_not_accumulate_between_processes() {
    let root = Server::scratch_dir();
    let live = root.join(format!("tilr-warm-{}", std::process::id()));
    std::fs::create_dir(&live).unwrap();
    let sentinel = live.join("tilrd-warm-b");
    std::fs::write(&sentinel, b"live process's pair").unwrap();
    let run = || {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "warm_executable_process_fixture", "--nocapture"])
            .env("TILR_WARM_PROCESS_FIXTURE", "1")
            .env("TMPDIR", &root)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path != &live)
            .collect::<Vec<_>>()
    };
    let first = run();
    assert_eq!(first.len(), 1);
    assert!(first[0].join("tilrd-warm-b").is_file());
    let second = run();
    assert_eq!(
        second.len(),
        1,
        "a second process must reclaim the dead pair"
    );
    assert!(!first[0].exists(), "the exited process's pair was removed");
    assert!(second[0].join("tilrd-warm-b").is_file());
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"live process's pair");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn warm_executable_links_reuse_inodes_and_replace_repeatedly() {
    use std::os::unix::fs::MetadataExt;
    fn identity(path: &Path) -> (u64, u64) {
        let metadata = std::fs::metadata(path).unwrap();
        (metadata.dev(), metadata.ino())
    }

    let dir = Server::scratch_dir();
    let exe = dir.join("tilrd");
    let peer = dir.join("tilrd-peer");
    let staged = dir.join("tilrd.new");
    link_executable(&exe);
    link_executable(&peer);
    let original = identity(&exe);
    assert_eq!(identity(&peer), original);
    let built = identity(Path::new(env!("CARGO_BIN_EXE_tilrd")));
    if built.0 == original.0 {
        assert_eq!(built, original, "reuse the original on the same filesystem");
    }

    let mut identities = Vec::new();
    for _ in 0..3 {
        link_replacement(&exe, &staged);
        let next = identity(&staged);
        assert_ne!(next, identity(&exe));
        std::fs::rename(&staged, &exe).unwrap();
        assert!(!staged.exists(), "rename must consume the staged path");
        assert_eq!(identity(&exe), next);
        assert_eq!(identity(&peer), original, "other installations stay intact");
        identities.push(next);
    }
    assert_eq!(identities[1], original);
    assert_eq!(identities[0], identities[2]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_command_running_across_a_reload_is_reported_when_it_ends() {
    let server = Server::start(&[]);
    let (fifo, mut release) = activity_fifo(&server, "activity-release");
    let command = script(
        &server,
        "foreground.sh",
        &format!(
            "printf 'foreground-ready\\n'\nread -r _ < '{}'\n",
            fifo.display()
        ),
    );
    let mut client = Client::connect(&server).await;
    let pane = client.open_pane().await;
    client.type_line(pane, &command).await;
    client.wait_screen("foreground-ready").await;
    client = reload(&server, client).await;
    client.hello().await;
    client.subscribe(pane).await;
    client
        .wait_for(|msg| match msg {
            server_message::Msg::Frame(frame) if frame.pane_id == pane.to_string() => Some(()),
            _ => None,
        })
        .await;
    client.activities.clear();
    release_activity_fifo(&mut release);
    let activity = client
        .wait_for(|msg| match msg {
            server_message::Msg::PaneActivity(a)
                if a.kind == tilr_proto::PaneActivityKind::CommandFinished as i32 =>
            {
                Some(a.clone())
            }
            _ => None,
        })
        .await;
    assert_eq!(activity.pane_id, pane.to_string());
    assert!(activity.at_ms > 0);
}

#[tokio::test]
async fn hyperlinks_are_plain_text_after_a_reload_and_new_ones_work() {
    let server = Server::start(&[]);
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;
    client
        .type_line(
            pane_id,
            r"printf '\033]8;;https://example.com/\033\\old-link\033]8;;\033\\\n'",
        )
        .await;
    client
        .wait_for(|msg| match msg {
            tilr_proto::server_message::Msg::Frame(frame)
                if frame
                    .changed
                    .iter()
                    .flat_map(|row| &row.runs)
                    .any(|run| run.text == "old-link" && run.link != 0) =>
            {
                Some(())
            }
            _ => None,
        })
        .await;

    server.signal("-USR1");
    let mut client = reconnect(&server, client).await;
    client.subscribe(pane_id).await;
    let frame = client
        .wait_for(|msg| match msg {
            tilr_proto::server_message::Msg::Frame(frame) if frame.full => Some(frame.clone()),
            _ => None,
        })
        .await;
    assert!(frame.links.is_empty());
    assert!(
        frame
            .changed
            .iter()
            .flat_map(|row| &row.runs)
            .all(|run| run.link == 0)
    );
    assert!(
        frame
            .changed
            .iter()
            .flat_map(|row| &row.runs)
            .any(|run| run.text == "old-link" && run.link == 0)
    );

    client
        .type_line(
            pane_id,
            r"printf '\033]8;;https://example.org/\033\\new-link\033]8;;\033\\\n'",
        )
        .await;
    let frame = client
        .wait_for(|msg| match msg {
            tilr_proto::server_message::Msg::Frame(frame)
                if frame
                    .changed
                    .iter()
                    .flat_map(|row| &row.runs)
                    .any(|run| run.text == "new-link" && run.link != 0) =>
            {
                Some(frame.clone())
            }
            _ => None,
        })
        .await;
    let run = frame
        .changed
        .iter()
        .flat_map(|row| &row.runs)
        .find(|run| run.text == "new-link")
        .unwrap();
    assert_eq!(frame.links[run.link as usize - 1], "https://example.org/");
}

/// What must hold after any reload: the shell in `pane_id` is the same one,
/// with its state and what it printed, and the server works as before.
async fn assert_pane_survived(server: &mut Server, mut client: Client, pane_id: PaneId) {
    assert!(server.is_running());
    client.hello().await;
    let panes = client.list_panes().await;
    assert_eq!(panes.len(), 1);
    assert_eq!(panes[0].pane_id, pane_id.to_string());
    assert_eq!((panes[0].cols, panes[0].rows), (100, 30));

    client.subscribe(pane_id).await;
    // The screen from before the reload is still there.
    client.wait_screen("before the reload").await;
    // A variable set before the reload is still set: same shell process.
    client
        .type_line(pane_id, "echo \"kept=$KEPT pid=$$\"")
        .await;
    client.wait_screen("kept=yes pid=").await;
    let pid_line = |text: String| {
        text.lines()
            .rev()
            .find(|line| line.contains("pid="))
            .map(str::to_owned)
    };
    assert_eq!(
        pid_line(client.screen.text()),
        pid_line(std::fs::read_to_string(server.dir.join("pid")).unwrap())
    );

    // New panes open as before, and the clipboard still works.
    let new_pane = client.open_pane().await;
    assert_ne!(new_pane, pane_id);
    client.put_clipboard(1, "image/png", &image(500)).await;
    assert!(client.clipboard_ack().await.ok);
    let check = script(server, "check.sh", CLAUDE_CHECK_IMAGE);
    assert_eq!(client.run(new_pane, &check).await, 0);
    server.wait_panes_resumed(1).await;
}

/// Open a pane and leave marks in its shell for [`assert_pane_survived`].
async fn pane_with_marks(server: &Server, client: &mut Client) -> PaneId {
    let pane_id = client.open_pane().await;
    let pid_file = server.dir.join("pid");
    client
        .type_line(
            pane_id,
            &format!(
                "KEPT=yes; echo 'before the reload'; echo \"kept=$KEPT pid=$$\" > '{}'",
                pid_file.display()
            ),
        )
        .await;
    client.wait_screen("before the reload").await;
    assert_eq!(client.run(pane_id, "true").await, 0);
    pane_id
}

#[tokio::test]
async fn panes_survive_a_reload_asked_for_with_a_signal() {
    let mut server = Server::start(&[]);
    let mut client = Client::connect(&server).await;
    let pane_id = pane_with_marks(&server, &mut client).await;

    server.signal("-USR1");
    let client = reconnect(&server, client).await;
    assert_pane_survived(&mut server, client, pane_id).await;
}

/// The panes are the built-in pane provider's by default: a reload of the server
/// keeps them, the provider reloading after it and taking them over.
#[tokio::test]
async fn panes_of_the_built_in_pane_provider_survive_a_reload_of_the_server() {
    let mut server = Server::start(&[]);
    let mut client = Client::connect(&server).await;
    let pane_id = pane_with_marks(&server, &mut client).await;
    assert!(server.logged("instance panes is up"));

    server.signal("-USR1");
    let client = reconnect(&server, client).await;
    server
        .wait_logged("pane provider took over 1 pane(s) after a reload")
        .await;
    assert_pane_survived(&mut server, client, pane_id).await;
}

#[tokio::test]
async fn replacement_waits_for_an_explicit_request_and_keeps_the_shells() {
    let dir = Server::scratch_dir();
    let exe = dir.join("tilrd");
    link_executable(&exe);
    let mut server = Server::start_awaiting_formats(dir.clone(), &exe, &[]);
    let mut client = Client::connect(&server).await;
    let pane_id = pane_with_marks(&server, &mut client).await;

    let staged = dir.join("tilrd.new");
    link_replacement(&exe, &staged);
    let startup = server.log_position();
    std::fs::rename(&staged, &exe).unwrap();
    assert_eq!(client.run(pane_id, "true").await, 0);
    assert!(!server.logged("reloading"));

    let mut request = Command::new(&exe);
    request.arg("reload");
    // Linux installations need no external process-listing tools.
    #[cfg(target_os = "linux")]
    request.env("PATH", exe.parent().unwrap().join("no-process-tools"));
    let output = request.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    server.wait_formats_started(startup).await;
    server.wait_resume_started(startup).await;
    let client = reconnect(&server, client).await;
    server.wait_logged("SIGUSR1 came: reload requested").await;
    assert_pane_survived(&mut server, client, pane_id).await;
}

#[tokio::test]
async fn an_explicit_request_selects_only_its_installation_without_a_socket() {
    let root = Server::scratch_dir();
    let first = root.join("first installation");
    let second = root.join("second installation");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let exe = first.join("renamed-server");
    let other_exe = second.join("tilrd");
    link_executable(&exe);
    link_executable(&other_exe);
    let mut server = Server::start_in(first, &exe, &["--no-socket"]);
    let other = Server::start_in(second, &other_exe, &[]);
    let mut client = Client::connect(&server).await;
    let mut other_client = Client::connect(&other).await;
    let pane_id = pane_with_marks(&server, &mut client).await;
    let other_pane = other_client.open_pane().await;
    let mut request = Command::new(&exe);
    request.arg("reload");
    // Linux installations need no external process-listing tools.
    #[cfg(target_os = "linux")]
    request.env("PATH", exe.parent().unwrap().join("no-process-tools"));
    let output = request.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let client = reconnect(&server, client).await;
    assert_pane_survived(&mut server, client, pane_id).await;
    assert_eq!(other_client.run(other_pane, "true").await, 0);
    assert!(!other.logged("reload requested"));
}

#[tokio::test]
async fn an_explicit_request_from_another_directory_reaches_a_server_started_by_a_relative_path() {
    let dir = Server::scratch_dir();
    let exe = dir.join("tilrd");
    link_executable(&exe);
    let elsewhere = dir.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let mut command = Command::new("./tilrd");
    command.current_dir(&dir);
    let mut server = Server::start_command(command, dir.clone(), &[], "", &[]);
    let mut client = Client::connect(&server).await;
    let pane_id = pane_with_marks(&server, &mut client).await;

    let mut request = Command::new(&exe);
    request.arg("reload").current_dir(&elsewhere);
    // Linux installations need no external process-listing tools.
    #[cfg(target_os = "linux")]
    request.env("PATH", exe.parent().unwrap().join("no-process-tools"));
    let output = request.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    server.wait_logged("SIGUSR1 came: reload requested").await;
    let client = reconnect(&server, client).await;
    assert_pane_survived(&mut server, client, pane_id).await;
}

#[test]
fn an_explicit_request_with_no_server_starts_nothing() {
    let dir = Server::scratch_dir();
    let exe = dir.join("tilrd");
    link_executable(&exe);
    let mut request = Command::new(&exe);
    request.arg("reload");
    // Linux installations need no external process-listing tools.
    #[cfg(target_os = "linux")]
    request.env("PATH", exe.parent().unwrap().join("no-process-tools"));
    let output = request.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty());
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
}

#[test]
fn the_obsolete_auto_reload_option_is_rejected() {
    let output = Command::new(env!("CARGO_BIN_EXE_tilrd"))
        .arg("--no-auto-reload")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("unexpected argument"));
}

#[tokio::test]
async fn a_broken_executable_is_not_reloaded_into() {
    let dir = Server::scratch_dir();
    let exe = dir.join("tilrd");
    link_executable(&exe);
    let mut server = Server::start_in(dir.clone(), &exe, &[]);
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;

    // An upgrade gone wrong: the new file does not run.
    let staged = dir.join("tilrd.new");
    std::fs::write(&staged, "#!/bin/sh\nexit 1\n").unwrap();
    let mut mode = std::fs::metadata(&staged).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut mode, 0o755);
    std::fs::set_permissions(&staged, mode).unwrap();
    std::fs::rename(&staged, &exe).unwrap();

    server.signal("-USR1");
    server.wait_logged("not reloading").await;
    // The server carries on with the code it has.
    assert!(server.is_running());
    assert_eq!(client.run(pane_id, "true").await, 0);
}

#[tokio::test]
async fn a_reload_into_a_loose_state_or_runtime_directory_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Server::scratch_dir();
    let exe = dir.join("tilrd");
    link_executable(&exe);
    let mut server = Server::start_in(dir.clone(), &exe, &[]);
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;

    // The runtime directory is already refused where the state to check is
    // written; the state directory by the check of the new executable.
    for (name, said) in [
        (
            "state",
            "the new executable could not resume: the state directory",
        ),
        (
            "runtime",
            "the new executable could not resume: write the state to check: the directory",
        ),
    ] {
        let loose = dir.join(name);
        std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o755)).unwrap();
        server.signal("-USR1");
        server
            .wait_logged(&format!(
                "not reloading: {said} {} is open to other users (mode 0755)",
                loose.display()
            ))
            .await;
        // The server carries on, as it was, in the same process.
        assert!(server.is_running());
        assert_eq!(client.run(pane_id, "true").await, 0);
        std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
}

#[tokio::test]
async fn an_executable_that_reads_another_state_format_is_not_reloaded_into() {
    let dir = Server::scratch_dir();
    let exe = dir.join("tilrd");
    link_executable(&exe);
    // Retain the running inode after a rejected script replaces its pathname.
    let running_exe = dir.join("tilrd-running");
    std::fs::hard_link(&exe, &running_exe).unwrap();
    let mut server = Server::start_awaiting_formats(dir.clone(), &exe, &[]);
    let mut client = Client::connect(&server).await;
    let pane_id = pane_with_marks(&server, &mut client).await;

    // The formats the running server writes, as it reports them itself.
    let formats = Command::new(&exe)
        .env_remove("RUST_LOG")
        .arg("state-formats")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(formats.stdout).unwrap(),
        "supervisor-state 3\npane-state 3\npanes-state 1\nbus-state 1\nunix-socket 1\nreload-check 1\n"
    );

    // A successor with incompatible panes, or one that would silently
    // discard the broker's state, must leave this connection and shell alone.
    for (advertised, reason) in [
        (
            "supervisor-state 3\npane-state 2",
            "reads pane-state format 2, this server writes 3",
        ),
        (
            "supervisor-state 3\npane-state 3\npanes-state 1\nunix-socket 1\nreload-check 1",
            "it does not say which bus-state format it reads",
        ),
    ] {
        let staged = dir.join("tilrd.new");
        std::fs::write(
            &staged,
            format!("#!/bin/sh\n{STATE_FORMATS_STARTUP}echo '{advertised}'\n"),
        )
        .unwrap();
        let mut mode = std::fs::metadata(&staged).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut mode, 0o755);
        std::fs::set_permissions(&staged, mode).unwrap();
        let startup = server.log_position();
        std::fs::rename(&staged, &exe).unwrap();
        server.signal("-USR1");
        server.wait_formats_started(startup).await;
        server.wait_logged(reason).await;
        assert!(server.is_running());
        assert_eq!(client.run(pane_id, "true").await, 0);
    }

    // A version that reads this server's state is then reloaded into.
    // Differ from the running original, not just the rejected script on disk.
    let staged = dir.join("tilrd.new");
    link_replacement(&running_exe, &staged);
    let startup = server.log_position();
    std::fs::rename(&staged, &exe).unwrap();
    server.signal("-USR1");
    server.wait_formats_started(startup).await;
    server.wait_resume_started(startup).await;
    let client = reconnect(&server, client).await;
    assert_pane_survived(&mut server, client, pane_id).await;
}

#[tokio::test]
async fn a_reload_shows_in_no_command_line_and_leaves_no_file_behind() {
    let server = Server::start(&[]);
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;
    assert_eq!(client.run(pane_id, "true").await, 0);
    let pane_pid = client.list_panes().await[0].pid;
    let before = (process_args(server.child.id()), process_args(pane_pid));
    assert!(before.1.contains(&format!("pane --id {pane_id} ")));

    let mut client = reload(&server, client).await;
    client.subscribe(pane_id).await;
    assert_eq!(client.run(pane_id, "true").await, 0);
    server.wait_panes_resumed(1).await;

    // Same processes, looking the same.
    assert_eq!(client.list_panes().await[0].pid, pane_pid);
    let after = (process_args(server.child.id()), process_args(pane_pid));
    assert_eq!(after, before);
    // What they handed over was taken and removed.
    let runtime = server.dir.join("runtime");
    let left: Vec<_> = [runtime.clone(), runtime.join("panes")]
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flat_map(|entries| entries.flatten())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".state"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn a_reload_with_no_panes_open_works() {
    let mut server = Server::start(&[]);
    let client = Client::connect(&server).await;
    let mut client = reload(&server, client).await;
    assert!(server.is_running());
    assert!(client.list_panes().await.is_empty());
    let pane_id = client.open_pane().await;
    assert_eq!(client.run(pane_id, "true").await, 0);
}

#[tokio::test]
async fn every_pane_keeps_its_own_shell_across_a_reload() {
    let server = Server::start(&[]);
    let mut client = Client::connect(&server).await;
    let mut panes = Vec::new();
    for name in ["one", "two", "three"] {
        let pane_id = client.open_pane().await;
        assert_eq!(client.run(pane_id, &format!("NAME={name}")).await, 0);
        panes.push((
            pane_id,
            name,
            shell_pid(&server, &mut client, pane_id).await,
        ));
    }

    let mut client = reload(&server, client).await;
    assert_eq!(client.list_panes().await.len(), 3);
    for (pane_id, name, pid) in panes {
        client.subscribe(pane_id).await;
        client.type_line(pane_id, "echo \"name=$NAME\"").await;
        client.wait_row(&format!("name={name}")).await;
        assert_eq!(shell_pid(&server, &mut client, pane_id).await, pid);
        client
            .send(Msg::Unsubscribe(Unsubscribe {
                pane_id: pane_id.to_string(),
            }))
            .await;
    }
}

#[tokio::test]
async fn output_printed_during_a_reload_is_not_lost() {
    let server = Server::start(&[]);
    let mut client = Client::connect(&server).await;
    // Tall enough to show every line at once.
    let pane_id = client.open_pane_with(100, 60, "").await;
    client
        .type_line(
            pane_id,
            "i=1; while [ $i -le 40 ]; do echo \"tick-$i\"; i=$((i+1)); sleep 0.1; done",
        )
        .await;
    client.wait_row("tick-5").await;

    // The loop keeps printing while the supervisor and the pane process are
    // being replaced.
    let mut client = reload(&server, client).await;
    client.subscribe(pane_id).await;
    client.wait_row("tick-40").await;
    for tick in 1..=40 {
        let row = format!("tick-{tick}");
        assert!(
            client.screen.has_row(&row),
            "missing {row}:\n{}",
            client.screen.text()
        );
    }
}

#[tokio::test]
async fn input_typed_just_before_a_reload_reaches_the_shell() {
    let server = Server::start(&[]);
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;
    assert_eq!(client.run(pane_id, "true").await, 0);

    let out = server.dir.join("typed");
    client
        .type_line(pane_id, &format!("echo once >> '{}'", out.display()))
        .await;
    let mut client = reload(&server, client).await;
    client.subscribe(pane_id).await;
    assert_eq!(client.run(pane_id, "true").await, 0);
    // Delivered, and not twice.
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "once\n");
}

#[tokio::test]
async fn a_server_can_reload_again_and_again() {
    let mut server = Server::start(&[]);
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;
    assert_eq!(client.run(pane_id, "COUNT=0").await, 0);
    let pid = shell_pid(&server, &mut client, pane_id).await;

    for round in 1..=3 {
        client = reload(&server, client).await;
        client.subscribe(pane_id).await;
        assert_eq!(client.run(pane_id, "COUNT=$((COUNT+1))").await, 0);
        client.type_line(pane_id, "echo \"count=$COUNT\"").await;
        client.wait_row(&format!("count={round}")).await;
        assert_eq!(shell_pid(&server, &mut client, pane_id).await, pid);
    }
    assert!(server.is_running());
}

#[tokio::test]
async fn a_shell_that_exits_after_a_reload_still_reports_its_exit_code() {
    let server = Server::start(&[]);
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;
    assert_eq!(client.run(pane_id, "true").await, 0);

    let mut client = reload(&server, client).await;
    client.subscribe(pane_id).await;
    assert_eq!(client.run(pane_id, "true").await, 0);
    client.type_line(pane_id, "exit 4").await;
    assert_eq!(client.pane_exit_code(pane_id).await, 4);
    assert!(client.list_panes().await.is_empty());
}

#[tokio::test]
async fn a_closing_pane_is_still_killed_after_a_reload() {
    let server = Server::start(&[]);
    let mut client = Client::connect(&server).await;
    // The pane's program ignores SIGHUP: only the kill at the close
    // deadline ends it.
    client
        .send(Msg::CreatePane(CreatePane {
            cols: 80,
            rows: 24,
            command: vec![
                "/bin/sh".into(),
                "-c".into(),
                "trap '' HUP; echo \"pid-$$\"; sleep 1000".into(),
            ],
            cwd: String::new(),
            request_id: 7,
        }))
        .await;
    let pane_id: PaneId = client
        .wait_for(|msg| match msg {
            server_message::Msg::PaneCreated(created) if created.request_id == 7 => {
                Some(created.pane.as_ref().unwrap().pane_id.parse().unwrap())
            }
            _ => None,
        })
        .await;
    client.subscribe(pane_id).await;
    client.wait_screen("pid-").await;
    let program: u32 = client
        .screen
        .text()
        .split("pid-")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap()
        .parse()
        .unwrap();

    client
        .send(Msg::ClosePane(ClosePane {
            pane_id: pane_id.to_string(),
        }))
        .await;
    // Once the server answers, the close is on its way to the pane ahead
    // of the reload, which comes well within the 2 s deadline.
    client.list_panes().await;
    let mut client = reload(&server, client).await;

    eventually("the program is killed", || !process_alive(program)).await;
    // The client sees the pane exit, unless that was before it connected.
    if client
        .list_panes()
        .await
        .iter()
        .any(|pane| pane.pane_id == pane_id.to_string())
    {
        client.pane_exit_code(pane_id).await;
    }
    assert!(client.list_panes().await.is_empty());
    server.wait_panes_resumed(1).await;
}

#[tokio::test]
async fn the_cursor_under_origin_mode_is_where_it_was_after_a_reload() {
    let server = Server::start(&[]);
    let mut client = Client::connect(&server).await;
    // A scrolling region on rows 3 to 8 and origin mode: the cursor at 2;5
    // is on screen row 4. After a line (not echoed) the program prints the
    // rest of the word where the cursor is.
    client
        .send(Msg::CreatePane(CreatePane {
            cols: 40,
            rows: 12,
            command: vec![
                "/bin/sh".into(),
                "-c".into(),
                "stty -echo; printf '\\033[3;8r\\033[?6h\\033[2;5Hmar'; read line; printf 'ker'; \
                 sleep 1000"
                    .into(),
            ],
            cwd: String::new(),
            request_id: 7,
        }))
        .await;
    let pane_id: PaneId = client
        .wait_for(|msg| match msg {
            server_message::Msg::PaneCreated(created) if created.request_id == 7 => {
                Some(created.pane.as_ref().unwrap().pane_id.parse().unwrap())
            }
            _ => None,
        })
        .await;
    client.subscribe(pane_id).await;
    client.wait_row("    mar").await;
    assert_eq!(client.screen.rows[3].trim_end(), "    mar");

    let mut client = reload(&server, client).await;
    client.subscribe(pane_id).await;
    client.wait_row("    mar").await;
    client.type_line(pane_id, "go").await;
    client.wait_screen("ker").await;
    assert_eq!(
        client.screen.rows[3].trim_end(),
        "    marker",
        "screen:\n{}",
        client.screen.text()
    );
}

#[tokio::test]
async fn the_title_and_directory_of_a_pane_are_kept_across_a_reload() {
    let server = Server::start(&[]);
    let mut client = Client::connect(&server).await;
    let cwd = server.dir.display().to_string();
    let pane_id = client.open_pane_with(100, 30, &cwd).await;
    client
        .type_line(pane_id, "printf '\\033]2;my title\\007'")
        .await;
    let before = loop {
        let panes = client.pushed_pane_list().await;
        if panes[0].title == "my title" {
            break panes[0].clone();
        }
    };
    assert_eq!(before.cwd, cwd);

    let mut client = reload(&server, client).await;
    let after = client.list_panes().await.remove(0);
    assert_eq!(after.title, "my title");
    assert_eq!(after.cwd, cwd);
    assert_eq!(after.created_at_ms, before.created_at_ms);
    assert_eq!(after.command, before.command);
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn the_pane_process_title_is_set_again_after_a_reload() {
    let TitleTest {
        server,
        controller,
        mut client,
        pane,
        shell,
        pid,
        hook,
        points,
    } = TitleTest::start().await;
    client
        .type_line(pane, "cd /tmp; printf '\\033]7;file://localhost/tmp\\007'")
        .await;
    let suffix = format!("[shell {shell} in /tmp]");
    let point = wait_process_title(&controller, &hook, pid, &suffix).await;
    let before = process_args(pid);
    assert!(before.contains("--cols 100 --rows 30"));
    let resumed = format!("pane-resume-live:{pane}");
    std::fs::write(&points, format!("{resumed}=pause")).unwrap();
    point.release().await;

    let mut client = reload(&server, client).await;
    let live = controller.wait(&resumed).await;
    let after_pid = client.list_panes().await[0].pid;
    std::fs::write(&points, format!("{hook}=pause")).unwrap();
    live.release().await;
    let point = wait_process_title(&controller, &hook, after_pid, &suffix).await;
    assert_eq!(process_args(after_pid), before);
    std::fs::remove_file(points).unwrap();
    point.release().await;
    client.subscribe(pane).await;
    assert_eq!(client.run(pane, "test \"$PWD\" = /tmp").await, 0);
}

#[tokio::test]
async fn stopping_the_server_ends_the_shells() {
    let server = Server::start(&[]);
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;
    let pid = shell_pid(&server, &mut client, pane_id).await;
    assert!(process_alive(pid));

    server.signal("-TERM");
    eventually("the shell exits", || !process_alive(pid)).await;
}

#[tokio::test]
async fn stopping_the_server_after_a_reload_ends_the_shells() {
    let server = Server::start(&[]);
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;
    let pid = shell_pid(&server, &mut client, pane_id).await;

    let mut client = reload(&server, client).await;
    client.subscribe(pane_id).await;
    assert_eq!(client.run(pane_id, "true").await, 0);
    assert!(process_alive(pid));

    server.signal("-TERM");
    eventually("the shell exits", || !process_alive(pid)).await;
}

// What follows makes a reload go wrong at a chosen place, see `tilrd-common/src/fail.rs`.

/// A copy of the server in a directory of its own, where things go wrong as
/// `failpoints` says.
#[cfg(feature = "failpoints")]
fn failing_server(failpoints: &str) -> (Server, PathBuf) {
    let dir = Server::scratch_dir();
    let exe = dir.join("tilrd");
    link_executable(&exe);
    (Server::start_failing(dir, &exe, &[], failpoints), exe)
}

/// Install a "new version" over the executable: another file that runs the
/// same.
#[cfg(feature = "failpoints")]
fn replace(exe: &Path) {
    let staged = exe.with_extension("new");
    link_replacement(exe, &staged);
    std::fs::rename(&staged, exe).unwrap();
}

/// Where the test clock of [`clocked_server`] starts, in microseconds.
#[cfg(feature = "failpoints")]
const CLOCK_START_US: u64 = 1_700_000_000_000_000;

/// A server on a warmed copy of the executable that waits for a successor to
/// start before it bounds the compatibility check, and runs on a test clock
/// at [`CLOCK_START_US`]. Returns it with its executable and the clock file.
#[cfg(feature = "failpoints")]
fn clocked_server(failpoints: &str) -> (Server, PathBuf, PathBuf) {
    let dir = Server::scratch_dir();
    let exe = dir.join("tilrd");
    link_executable(&exe);
    let clock = dir.join("clock");
    set_test_time(&clock, CLOCK_START_US);
    let server = Server::start_full(
        dir,
        &exe,
        &[],
        failpoints,
        &[
            ("TILR_TEST_STATE_FORMATS_STARTUP", "1"),
            ("TILR_TEST_TIME_FILE", clock.to_str().unwrap()),
        ],
    );
    (server, exe, clock)
}

/// A rejected successor leaves the same connection, shell and server in place.
#[cfg(feature = "failpoints")]
async fn assert_reload_refused(failpoint: &str, reason: &str) {
    let (mut server, exe) = failing_server(failpoint);
    let mut client = Client::connect(&server).await;
    let pane_id = pane_with_marks(&server, &mut client).await;
    let pid = shell_pid(&server, &mut client, pane_id).await;

    replace(&exe);
    server.signal("-USR1");
    server.wait_logged(reason).await;

    assert!(server.is_running());
    assert_eq!(client.run(pane_id, "test \"$KEPT\" = yes").await, 0);
    assert_eq!(shell_pid(&server, &mut client, pane_id).await, pid);
    let other = client.open_pane().await;
    assert_eq!(client.run(other, "true").await, 0);
}

/// Exercise the predecessor's version check against the actual bus executable.
#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_pre_bus_server_refuses_the_bus_build_and_keeps_its_clients_and_panes() {
    assert_reload_refused(
        "reload-pre-bus=error",
        "reads supervisor-state format 3, this server writes 2",
    )
    .await;
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_reload_that_fails_before_the_handover_leaves_everything_as_it_was() {
    assert_reload_refused("reload-before-exec=error", "reload failed").await;
}

/// The pane provider reloads on its own when the server's reload fails before
/// the exec (it was told `reloading`): a `tilr.v1` client that kept its
/// connection keeps its frames, the forwarding opening `pane.output` again once
/// the provider is back, starting with a full frame.
#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_client_keeps_its_frames_when_the_pane_provider_reloads_on_its_own() {
    let (server, _) = failing_server("reload-before-exec=error");
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;
    client.subscribe(pane_id).await;
    client.type_line(pane_id, "echo before-$((40+2))").await;
    client.wait_screen("before-42").await;

    server.signal("-USR1");
    server.wait_logged("reload failed").await;
    server
        .wait_logged("pane provider took over 1 pane(s) after a reload")
        .await;
    let pane = pane_id.to_string();
    client
        .wait_for(|msg| match msg {
            tilr_proto::server_message::Msg::Frame(frame)
                if frame.pane_id == pane && frame.full =>
            {
                Some(())
            }
            _ => None,
        })
        .await;
    assert!(client.screen.text().contains("before-42"));
    client.type_line(pane_id, "echo after-$((40+3))").await;
    client.wait_screen("after-43").await;
    assert!(server.logged("tilr.v1 forwarding: pane.output opened again"));
}

/// The pane provider is on its way back (exec'd on its own after a reload the
/// server gave up, before its `Hello`): a `tilr.v1` client's `Hello` waits for
/// it and gets what the provider applied of its input in every pane.
#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_v1_hello_waits_for_the_pane_provider_on_its_way_back() {
    let (server, _) = failing_server("reload-before-exec=error;panes-hello-after-reload=pause");
    let pauses = PauseController::bind(&server.dir);
    let mut first = Client::connect(&server).await;
    let pane_id = first.open_pane().await;

    server.signal("-USR1");
    let paused = pauses.wait("panes-hello-after-reload").await;
    let mut client = Client::connect_silent(&server).await;
    client.client_id = "on-its-way".into();
    client.hello_as(PROTOCOL_VERSION).await;
    server
        .wait_logged("tilr.v1 forwarding: waiting for the holder of pane")
        .await;
    paused.release().await;
    let hello = client
        .wait_for(|msg| match msg {
            tilr_proto::server_message::Msg::HelloAck(ack) => Some(ack.clone()),
            _ => None,
        })
        .await;
    assert!(
        hello
            .applied_input
            .iter()
            .any(|ack| ack.pane_id == pane_id.to_string()),
        "{hello:?}"
    );
    assert!(!server.logged("the holder of pane is not up nor on its way"));
}

/// A pane printing all the time (`yes`) while the server reloads again and again:
/// the pane provider's connection is held as its output streams in, part of an
/// envelope read already, which the successor reads on from. The provider is kept
/// every time, and so are the pane and its shell.
#[tokio::test]
async fn a_pane_printing_all_the_time_keeps_its_shell_across_reloads() {
    let server = Server::start(&[]);
    let mut client = Client::connect(&server).await;
    // A large pane: its frames are larger than what one read of the socket takes.
    let pane_id = client.open_pane_with(400, 200, "").await;
    let pid = shell_pid(&server, &mut client, pane_id).await;
    client
        .type_line(pane_id, "yes \"$(printf '%0390d' 0)\"")
        .await;
    let row = "0".repeat(390);
    client.wait_row(&row).await;
    for round in 1..=5 {
        client = reload(&server, client).await;
        let panes = client.list_panes().await;
        assert_eq!(panes.len(), 1, "round {round}");
        assert_eq!(panes[0].pane_id, pane_id.to_string());
        client.subscribe(pane_id).await;
        client.wait_row(&row).await;
    }
    // Ctrl-C ends `yes`.
    client
        .send(Msg::Raw(RawInput {
            pane_id: pane_id.to_string(),
            data: Bytes::from_static(b"\x03"),
        }))
        .await;
    assert_eq!(shell_pid(&server, &mut client, pane_id).await, pid);
    assert!(!server.logged("bad frame"));
}

/// What a program in a pane must not get from the pane provider: the variables
/// the runner starts an instance with and the provider's bus connection (a
/// socket above descriptor 2). `TILR_CONFIG_DIR` is the server's own, as it was
/// when the server started the panes itself.
fn no_bus_in_pane(server: &Server) -> String {
    let config_dir = server.dir.join("config");
    script(
        server,
        "no-bus.sh",
        &format!(
            r#"leaks=0
for name in TILR_INSTANCE TILR_PANES_ENV TILR_BUS_FD TILR_BUS_SOCK TILR_BUS_TOKEN; do
  if env | grep -q "^$name="; then echo "leaked variable $name"; leaks=1; fi
done
if [ "$TILR_CONFIG_DIR" != '{}' ]; then echo "TILR_CONFIG_DIR=$TILR_CONFIG_DIR"; leaks=1; fi
for f in /dev/fd/*; do
  n=${{f##*/}}
  case $n in 0|1|2) continue ;; esac
  if [ -S "$f" ] || readlink "$f" 2>/dev/null | grep -q '^socket:'; then
    echo "leaked socket descriptor $n"; leaks=1
  fi
done
exit $leaks
"#,
            config_dir.display()
        ),
    )
}

async fn assert_no_bus_in_pane(server: &Server, client: &mut Client, pane_id: PaneId) {
    let check = no_bus_in_pane(server);
    let status = client.run(pane_id, &check).await;
    assert_eq!(status, 0, "{}", client.screen.text());
}

/// A program in a pane of the built-in provider cannot speak on the bus as the
/// provider: neither its descriptor nor its variables reach the pane, before and
/// after a reload of the server (the provider reloading after it).
#[tokio::test]
async fn a_program_in_a_pane_gets_neither_the_bus_connection_nor_its_variables() {
    let server = Server::start(&[]);
    let mut client = Client::connect(&server).await;
    let first = client.open_pane().await;
    assert_no_bus_in_pane(&server, &mut client, first).await;

    let mut client = reload(&server, client).await;
    server.wait_panes_resumed(1).await;
    client.hello().await;
    client.subscribe(first).await;
    assert_no_bus_in_pane(&server, &mut client, first).await;
    let second = client.open_pane().await;
    assert_no_bus_in_pane(&server, &mut client, second).await;
}

/// The same after the provider's own reload (the server's failed before its exec).
#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_pane_opened_after_the_providers_own_reload_gets_no_bus_connection() {
    let (server, _) = failing_server("reload-before-exec=error");
    let mut client = Client::connect(&server).await;
    let first = client.open_pane().await;

    server.signal("-USR1");
    server.wait_logged("reload failed").await;
    server.wait_panes_resumed(1).await;
    assert_no_bus_in_pane(&server, &mut client, first).await;
    let second = client.open_pane().await;
    assert_no_bus_in_pane(&server, &mut client, second).await;
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_pane_that_cannot_hand_over_carries_on_in_the_code_it_has() {
    let (mut server, _) = failing_server("pane-reload-before-exec=error");
    let mut client = Client::connect(&server).await;
    let pane_id = pane_with_marks(&server, &mut client).await;

    // The supervisor reloads; the pane process stays the one it was.
    let client = reload(&server, client).await;
    server.wait_logged("reload failed").await;
    assert_pane_survived(&mut server, client, pane_id).await;
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_pane_that_crashes_taking_over_is_lost_and_the_others_carry_on() {
    let (mut server, _) = failing_server("");
    let mut client = Client::connect(&server).await;
    let lost = client.open_pane().await;
    std::fs::write(
        server.dir.join("failpoints"),
        format!("pane-resume-live:{lost}=panic"),
    )
    .unwrap();
    let lost_shell = shell_pid(&server, &mut client, lost).await;
    let kept = client.open_pane().await;
    assert_eq!(client.run(kept, "KEPT=yes").await, 0);
    let kept_shell = shell_pid(&server, &mut client, kept).await;

    let mut client = reload(&server, client).await;
    server.wait_logged("pane process died").await;
    assert!(server.is_running());
    let panes = client.list_panes().await;
    assert_eq!(panes.len(), 1);
    assert_eq!(panes[0].pane_id, kept.to_string());
    client.subscribe(kept).await;
    assert_eq!(client.run(kept, "test \"$KEPT\" = yes").await, 0);
    assert_eq!(shell_pid(&server, &mut client, kept).await, kept_shell);
    // The shell of the lost pane does not linger without a pane.
    eventually("the shell of the lost pane exits", || {
        !process_alive(lost_shell)
    })
    .await;
}

/// The limit of reloading in place: once the new version has taken over
/// there is no old one to go back to. What the server checks beforehand
/// (the formats it reads, then a check run of its resume: the tests below)
/// is all that stands between a version that crashes on taking over and the
/// shells; this one passes the check and crashes after it.
#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_version_that_crashes_taking_over_ends_the_server_and_its_shells() {
    for failure in ["panic", "error"] {
        let (mut server, _) = failing_server(&format!("supervisor-resume-live={failure}"));
        let mut client = Client::connect(&server).await;
        let pane_id = client.open_pane().await;
        let pid = shell_pid(&server, &mut client, pane_id).await;

        server.signal("-USR1");
        eventually("the server ends", || !server.is_running()).await;
        // No shell is left running where nobody can reach it.
        eventually("the shell exits", || !process_alive(pid)).await;
    }
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_server_killed_in_the_middle_of_a_reload_leaves_no_shell_behind() {
    let (mut server, _) = failing_server("reload-before-exec=kill");
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;
    let pid = shell_pid(&server, &mut client, pane_id).await;

    server.signal("-USR1");
    eventually("the server ends", || !server.is_running()).await;
    eventually("the shell exits", || !process_alive(pid)).await;
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_second_atomic_replacement_before_exec_keeps_the_shells() {
    let (mut server, exe, clock) = clocked_server("reload-before-exec=pause");
    let pauses = PauseController::bind(&server.dir);
    let points = server.dir.join("failpoints");
    let mut client = Client::connect(&server).await;
    let pane_id = pane_with_marks(&server, &mut client).await;

    // The formats probe cannot start, as on a machine where the first launch
    // of a new executable takes seconds. Its time bound must not run yet.
    std::fs::write(
        &points,
        "state-formats-before-startup=pause;check-successor-before-startup=pause",
    )
    .unwrap();
    replace(&exe);
    let startup = server.log_position();
    server.signal("-USR1");
    let probe = pauses.wait("state-formats-before-startup").await;
    set_test_time(&clock, CLOCK_START_US + 10_000_000);
    assert!(
        !clock.with_extension("check-formats").exists(),
        "the probe's time bound runs before the probe has started"
    );
    probe.release().await;
    server.wait_formats_started(startup).await;

    // The resume check launches a second process. It needs its own startup
    // event even though the same executable just reported the formats.
    let resume = pauses.wait("check-successor-before-startup").await;
    set_test_time(&clock, CLOCK_START_US + 20_000_000);
    assert!(
        !clock.with_extension("check-successor").exists(),
        "the resume check's time bound runs before the successor has started"
    );
    std::fs::write(&points, "").unwrap();
    resume.release().await;

    let paused = pauses.wait("reload-before-exec").await;
    replace(&exe);
    paused.release().await;

    let client = reconnect(&server, client).await;
    assert_pane_survived(&mut server, client, pane_id).await;
    assert!(!server.logged("pane process died"));
}

// The successor shows it can resume before the exec: a check run of the
// executable on disk with the server's command line, configuration and a
// copy of its state.

/// What must hold after a refused reload: the same server process, the same
/// connection, the same shell with its variables, no state or check file
/// left.
async fn assert_nothing_changed(
    server: &mut Server,
    client: &mut Client,
    pane_id: PaneId,
    pid: u32,
) {
    assert!(server.is_running());
    assert_eq!(client.run(pane_id, "test \"$KEPT\" = yes").await, 0);
    assert_eq!(shell_pid(server, client, pane_id).await, pid);
    assert!(!server.logged("resumed after reload"));
    assert!(
        !server.logged("reloading exe="),
        "nothing was stopped for it"
    );
    let runtime = server.dir.join("runtime");
    let left: Vec<String> = [runtime.clone(), runtime.join("panes")]
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".state"))
        .collect();
    assert!(left.is_empty(), "left behind: {left:?}");
}

const REFUSED: &str = "not reloading: the new executable could not resume";

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_successor_that_panics_resuming_is_not_reloaded_into() {
    let (mut server, _) = failing_server("supervisor-resume=panic");
    let mut client = Client::connect(&server).await;
    let pane_id = pane_with_marks(&server, &mut client).await;
    let pid = shell_pid(&server, &mut client, pane_id).await;
    let server_pid = server.child.id();

    server.signal("-USR1");
    server.wait_logged(REFUSED).await;
    // The reason is logged.
    server.wait_logged("failpoint supervisor-resume").await;
    assert_eq!(server.child.id(), server_pid);
    assert_nothing_changed(&mut server, &mut client, pane_id, pid).await;
}

/// The running server's command line has what an older or broken release
/// does not accept (`tilr` starts its server with `--socket`): that release
/// would exit on it after the exec, with every shell.
#[tokio::test]
async fn a_successor_that_rejects_the_command_line_is_not_reloaded_into() {
    let dir = Server::scratch_dir();
    let exe = dir.join("tilrd");
    let real = dir.join("tilrd-real");
    link_executable(&exe);
    link_executable(&real);
    // In the scratch directory, the user's alone: not in /tmp, which is shared
    // and where the server serves a socket in a directory of its own.
    let socket = dir.join("rc.sock");
    let socket_arg = socket.display().to_string();
    let mut server = Server::start_awaiting_formats(dir.clone(), &exe, &["--socket", &socket_arg]);
    let mut client = Client::connect(&server).await;
    let pane_id = pane_with_marks(&server, &mut client).await;
    let pid = shell_pid(&server, &mut client, pane_id).await;

    // Reads the same state and says it can be checked, but knows no
    // --socket, as clap says it.
    let staged = dir.join("tilrd.new");
    std::fs::write(
        &staged,
        format!(
            "#!/bin/sh\n\
             if [ -n \"$TILR_RELOAD_CHECK\" ]; then\n{STATE_FORMATS_STARTUP}fi\n\
             for arg; do\n\
             [ \"$arg\" = --socket ] && {{ echo \"error: unexpected argument '--socket' found\" >&2; exit 2; }}\n\
             done\n\
             exec '{}' \"$@\"\n",
            real.display()
        ),
    )
    .unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(&staged, mode).unwrap();
    let startup = server.log_position();
    std::fs::rename(&staged, &exe).unwrap();

    server.signal("-USR1");
    server.wait_formats_started(startup).await;
    server.wait_resume_started(startup).await;
    server.wait_logged(REFUSED).await;
    // The log names the argument.
    server.wait_logged("unexpected argument '--socket'").await;
    assert_nothing_changed(&mut server, &mut client, pane_id, pid).await;
    assert!(socket.exists(), "the socket stays");
    drop(server);
    let _ = std::fs::remove_file(&socket);
}

/// A configuration file the running server read but the executable on disk
/// refuses (a key it does not know: an older release, or an edit made
/// since the start): the successor would stop on it after the exec.
#[tokio::test]
async fn a_successor_that_refuses_the_configuration_is_not_reloaded_into() {
    let dir = Server::scratch_dir();
    std::fs::create_dir_all(dir.join("config")).unwrap();
    std::fs::write(dir.join("config/server.toml"), "socks = false\n").unwrap();
    let mut server = Server::start_in(dir.clone(), Path::new(env!("CARGO_BIN_EXE_tilrd")), &[]);
    let mut client = Client::connect(&server).await;
    let pane_id = pane_with_marks(&server, &mut client).await;
    let pid = shell_pid(&server, &mut client, pane_id).await;

    std::fs::write(
        dir.join("config/server.toml"),
        "socks = false\nsocsk = true\n",
    )
    .unwrap();
    server.signal("-USR1");
    server.wait_logged(REFUSED).await;
    // The log says why.
    server.wait_logged("unknown field `socsk`").await;
    assert_nothing_changed(&mut server, &mut client, pane_id, pid).await;

    // Fixed, the next reload goes through.
    std::fs::write(dir.join("config/server.toml"), "socks = false\n").unwrap();
    let client = reload(&server, client).await;
    assert_pane_survived(&mut server, client, pane_id).await;
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_successor_that_never_answers_the_check_is_not_reloaded_into() {
    let dir = Server::scratch_dir();
    let exe = dir.join("tilrd");
    link_executable(&exe);
    let clock = dir.join("clock");
    const START_US: u64 = 1_700_000_000_000_000;
    set_test_time(&clock, START_US);
    let mut server = Server::start_full(
        dir,
        &exe,
        &[],
        "supervisor-resume=pause",
        &[("TILR_TEST_TIME_FILE", clock.to_str().unwrap())],
    );
    let pauses = PauseController::bind(&server.dir);
    let mut client = Client::connect(&server).await;
    let pane_id = pane_with_marks(&server, &mut client).await;
    let pid = shell_pid(&server, &mut client, pane_id).await;

    server.signal("-USR1");
    let _paused = pauses.wait("supervisor-resume").await;
    server
        .wait_logged("test deadline ready: check-successor")
        .await;
    // The server serves while the successor is deterministically paused.
    assert_eq!(client.run(pane_id, "test \"$KEPT\" = yes").await, 0);
    assert!(!server.logged(REFUSED));
    set_test_time(&clock, START_US + 9_999_999);
    signal_before_deadline(&clock, "check-successor").await;
    set_test_time(&clock, START_US + 10_000_000);
    signal_deadline(&clock, "check-successor").await;
    server.wait_logged("did not answer within 10 s").await;
    server.wait_logged(REFUSED).await;
    assert_nothing_changed(&mut server, &mut client, pane_id, pid).await;
}

/// A check that takes its time and passes: the server serves meanwhile,
/// then reloads in place, keeping its pid.
#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_successor_is_checked_while_the_server_serves_and_then_reloaded_into() {
    let (mut server, _) = failing_server("supervisor-resume=pause");
    let pauses = PauseController::bind(&server.dir);
    let mut client = Client::connect(&server).await;
    let pane_id = pane_with_marks(&server, &mut client).await;
    let server_pid = server.child.id();

    server.signal("-USR1");
    let paused = pauses.wait("supervisor-resume").await;
    assert_eq!(client.run(pane_id, "test \"$KEPT\" = yes").await, 0);
    assert!(!server.logged("resumed after reload"));
    paused.release().await;
    let client = reconnect(&server, client).await;
    assert_eq!(server.child.id(), server_pid);
    assert_pane_survived(&mut server, client, pane_id).await;
    assert!(!server.logged(REFUSED));
}

/// The pane id is only known after startup; each hit needs a fresh release.
#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_runtime_named_pause_holds_a_pane_check_until_released() {
    let (mut server, _) = failing_server("");
    let pauses = PauseController::bind(&server.dir);
    let mut client = Client::connect(&server).await;
    let pane = client.open_pane().await;
    let pid = shell_pid(&server, &mut client, pane).await;
    let name = format!("pane-resume:{pane}");
    let resumed = format!("resumed after reload pane=\"{pane}\"");
    std::fs::write(server.dir.join("failpoints"), format!("{name}=pause")).unwrap();

    for hit in 1..=2 {
        server.signal("-USR1");
        client = reconnect(&server, client).await;
        let paused = pauses.wait(&name).await;
        // The supervisor has resumed, but the pane's check is held. Its
        // shell stays alive and the supervisor still answers requests.
        assert!(server.is_running());
        assert!(process_alive(pid));
        assert_eq!(client.list_panes().await[0].pane_id, pane.to_string());
        paused.release().await;
        tokio::time::timeout(TIMEOUT, async {
            loop {
                let next = server.log_changed.notified();
                tokio::pin!(next);
                next.as_mut().enable();
                if count_logged(&server, &resumed) >= hit {
                    break;
                }
                next.await;
            }
        })
        .await
        .expect("pane did not resume after release");
        client.subscribe(pane).await;
        assert_eq!(shell_pid(&server, &mut client, pane).await, pid);
    }
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_disconnected_pause_controller_refuses_the_reload() {
    let (mut server, _) = failing_server("supervisor-resume=pause");
    let pauses = PauseController::bind(&server.dir);
    let mut client = Client::connect(&server).await;
    let pane = client.open_pane().await;
    server.signal("-USR1");
    drop(pauses.wait("supervisor-resume").await);
    server.wait_logged(REFUSED).await;
    server.wait_logged("wait for release").await;
    assert!(server.is_running());
    assert_eq!(client.run(pane, "true").await, 0);
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_pane_whose_successor_fails_the_check_carries_on() {
    let (mut server, _) = failing_server("pane-resume=panic");
    let mut client = Client::connect(&server).await;
    let pane_id = pane_with_marks(&server, &mut client).await;

    // The supervisor's check passes and it reloads; the pane process's
    // fails, and it stays the one it was.
    let client = reload(&server, client).await;
    server
        .wait_logged("the new executable could not resume")
        .await;
    server.wait_logged("reload failed").await;
    server.wait_logged("failpoint pane-resume").await;
    // The same shell: assert_pane_survived compares its pid too.
    assert_pane_survived(&mut server, client, pane_id).await;
    assert!(!server.logged("pane process died"));
}

// Signals that arrive while the successor starts, before it has its
// handlers, are held across the exec for it.

#[cfg(feature = "failpoints")]
fn count_logged(server: &Server, needle: &str) -> usize {
    server
        .log
        .lock()
        .unwrap()
        .iter()
        .filter(|line| line.contains(needle))
        .count()
}

/// Start a reload and come back once the successor is starting, sleeping
/// before its handlers are in place (`supervisor-resume-live=sleep:...`).
#[cfg(feature = "failpoints")]
async fn in_the_successor_starting(server: &Server) {
    server.signal("-USR1");
    server.wait_logged("reloading exe=").await;
    // The exec follows within milliseconds.
    tokio::time::sleep(Duration::from_millis(300)).await;
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn signals_arriving_while_the_successor_starts_are_held_for_it() {
    let (mut server, _) = failing_server("supervisor-resume-live=sleep:1500");
    let mut client = Client::connect(&server).await;
    let pane_id = pane_with_marks(&server, &mut client).await;
    let server_pid = server.child.id();

    in_the_successor_starting(&server).await;
    // Each of them, unheld, would end the server here.
    server.signal("-HUP");
    server.signal("-USR1");
    let client = reconnect(&server, client).await;
    drop(client);
    let started = tokio::time::Instant::now();
    while count_logged(&server, "resumed after reload with") < 2 {
        assert!(started.elapsed() < TIMEOUT, "no second reload");
        assert!(server.is_running(), "the server ended");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    server.wait_logged("SIGHUP ignored").await;
    server.wait_logged("SIGUSR1 came during the reload").await;
    assert_eq!(server.child.id(), server_pid);

    let survivor = Client::connect(&server).await;
    assert_pane_survived(&mut server, survivor, pane_id).await;
    let mut client = Client::connect(&server).await;
    let new_pane = client.open_pane().await;
    // A shell started after the held signals has none of them blocked: a
    // hangup ends it (128 + SIGHUP).
    assert_eq!(
        client
            .run(new_pane, "sh -c 'kill -HUP $$; echo survived'")
            .await,
        129
    );
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_sigterm_while_the_successor_starts_stops_the_server_cleanly() {
    let (mut server, _) = failing_server("supervisor-resume-live=sleep:1500");
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;
    let pid = shell_pid(&server, &mut client, pane_id).await;

    in_the_successor_starting(&server).await;
    server.signal("-TERM");
    let started = tokio::time::Instant::now();
    let status = loop {
        if let Some(status) = server.child.try_wait().unwrap() {
            break status;
        }
        assert!(started.elapsed() < TIMEOUT, "the server keeps running");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(
        status.success(),
        "a clean shutdown, not the signal: {status}"
    );
    server.wait_logged("shutting down").await;
    eventually("the shell exits", || !process_alive(pid)).await;
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_sigint_while_the_successor_starts_stops_the_server_cleanly() {
    let (mut server, _) = failing_server("supervisor-resume-live=sleep:1500");
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;
    let pid = shell_pid(&server, &mut client, pane_id).await;
    let socket = server.dir.join("runtime/tilrd.sock");
    assert!(socket.exists(), "the server has its Unix socket");

    in_the_successor_starting(&server).await;
    server.signal("-INT");
    let started = tokio::time::Instant::now();
    let status = loop {
        if let Some(status) = server.child.try_wait().unwrap() {
            break status;
        }
        assert!(started.elapsed() < TIMEOUT, "the server keeps running");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(
        status.success(),
        "a clean shutdown, not the signal: {status}"
    );
    server.wait_logged("SIGINT came during the reload").await;
    server.wait_logged("shutting down").await;
    eventually("the shell exits", || !process_alive(pid)).await;
    assert!(!socket.exists(), "the socket is left");
    assert!(
        !tilr_proto::local::lock_path(&socket).exists(),
        "the lock file is left"
    );
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_sigterm_while_the_supervisor_execs_waits_for_the_successor() {
    // The supervisor stops right before its exec; any of its threads could
    // take a signal there, and the one that did would hand it to an image
    // about to be replaced.
    let (mut server, _) = failing_server("reload-exec=sleep:1500");
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;
    let pid = shell_pid(&server, &mut client, pane_id).await;

    server.signal("-USR1");
    // Logged at the failpoint, after the signals are held.
    server.wait_logged("failpoint reload-exec: sleeping").await;
    server.signal("-TERM");
    let started = tokio::time::Instant::now();
    let status = loop {
        if let Some(status) = server.child.try_wait().unwrap() {
            break status;
        }
        assert!(started.elapsed() < TIMEOUT, "the server keeps running");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(
        status.success(),
        "a clean shutdown, not the signal: {status}"
    );
    server.wait_logged("SIGTERM came during the reload").await;
    server.wait_logged("shutting down").await;
    eventually("the shell exits", || !process_alive(pid)).await;
}

/// Wait for the server to end on its own.
#[cfg(feature = "failpoints")]
async fn exit_status(server: &mut Server) -> std::process::ExitStatus {
    let started = tokio::time::Instant::now();
    loop {
        if let Some(status) = server.child.try_wait().unwrap() {
            return status;
        }
        assert!(started.elapsed() < TIMEOUT, "the server keeps running");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_sigterm_while_the_reload_prepares_its_exec_stops_the_server() {
    // The supervisor stops after it read its events a last time, before
    // the panes' writers detach and the exec: the event a SIGTERM turns
    // into is not read there.
    let (mut server, _) = failing_server("reload-after-drain=sleep:1500");
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;
    let pid = shell_pid(&server, &mut client, pane_id).await;

    server.signal("-USR1");
    server
        .wait_logged("failpoint reload-after-drain: sleeping")
        .await;
    server.signal("-TERM");
    let status = exit_status(&mut server).await;
    assert!(
        status.success(),
        "a clean shutdown, not the signal: {status}"
    );
    // The exec went ahead.
    server.wait_logged("resumed after reload").await;
    server.wait_logged("SIGTERM came during the reload").await;
    server.wait_logged("shutting down").await;
    eventually("the shell exits", || !process_alive(pid)).await;
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_broken_pipe_after_a_failed_exec_does_not_kill_the_server() {
    // The exec fails in execvp, after the standard library set SIGPIPE to
    // its default for the new image. The test reads the server's stderr
    // itself, and stops reading it once the reload failed.
    let dir = Server::scratch_dir();
    let exe = dir.join("tilrd");
    link_executable(&exe);
    let mut command = Command::new(&exe);
    command.args(["--listen", "127.0.0.1:0"]);
    Server::environment(&mut command, &dir, "reload-exec-missing=error");
    command.stdin(Stdio::null()).stderr(Stdio::piped());
    let mut server = Server::spawn_owned(command, dir);
    let mut lines = BufReader::new(server.child.stderr.take().unwrap()).lines();
    let log = Arc::new(Mutex::new(Vec::new()));
    let addr = loop {
        let line = lines.next().expect("the server did not start").unwrap();
        let addr = line
            .split("listening on ")
            .nth(1)
            .map(|a| a.trim().to_owned());
        log.lock().unwrap().push(line);
        if let Some(addr) = addr {
            break addr;
        }
    };
    let sink = Arc::clone(&log);
    let reader = std::thread::spawn(move || {
        for line in lines.map_while(Result::ok) {
            let failed = line.contains("reload failed");
            sink.lock().unwrap().push(line);
            if failed {
                // Dropping the lines closes the pipe's read end.
                break;
            }
        }
    });
    server.addr = addr;
    server.log = log;
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;
    let pid = shell_pid(&server, &mut client, pane_id).await;

    server.signal("-USR1");
    eventually("the reload fails", || reader.is_finished()).await;
    reader.join().unwrap();
    assert!(server.logged("exec "), "{:?}", server.log.lock().unwrap());

    // A new connection is logged, to a pipe nobody reads any more.
    let mut other = Client::connect(&server).await;
    other.hello().await;
    assert!(server.is_running(), "ended by the broken pipe");
    assert_eq!(client.run(pane_id, "true").await, 0);
    assert_eq!(shell_pid(&server, &mut client, pane_id).await, pid);
    assert!(server.is_running());
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_storm_of_reload_signals_costs_no_shell() {
    let (mut server, _, clock) = clocked_server("");
    let pauses = PauseController::bind(&server.dir);
    let points = server.dir.join("failpoints");
    let mut client = Client::connect(&server).await;
    let pane_id = pane_with_marks(&server, &mut client).await;
    let server_pid = server.child.id();
    drop(client);

    // Hold the first formats probe before its startup handshake, as if it
    // could not get scheduled. A pre-start deadline would cancel this reload.
    std::fs::write(
        &points,
        "state-formats-before-startup=pause;reload-exec=pause",
    )
    .unwrap();
    server.signal("-USR1");
    let probe = pauses.wait("state-formats-before-startup").await;
    set_test_time(&clock, CLOCK_START_US + 10_000_000);
    if clock.with_extension("check-formats").exists() {
        // The unhandshaken path publishes its deadline before starting the
        // probe. Force that deadline while the probe still cannot proceed.
        server
            .wait_logged("test deadline ready: check-formats")
            .await;
        signal_deadline(&clock, "check-formats").await;
        server.wait_logged("state-formats did not finish").await;
    } else {
        probe.release().await;
    }
    let first_exec = pauses.wait("reload-exec").await;

    // Start the periodic storm in a successor's pre-handler window. Only
    // the traffic cadence uses time; startup ordering uses the pause.
    std::fs::write(&points, "supervisor-resume-live=pause").unwrap();
    first_exec.release().await;
    let startup = pauses.wait("supervisor-resume-live").await;
    std::fs::write(&points, "").unwrap();
    let mut startup = Some(startup);
    let mut ticks = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_millis(20),
        Duration::from_millis(20),
    );
    for _ in 0..150 {
        ticks.tick().await;
        // SAFETY: kill has no memory-safety preconditions.
        assert_eq!(
            unsafe { libc::kill(server_pid as libc::pid_t, libc::SIGUSR1) },
            0
        );
        if let Some(startup) = startup.take() {
            startup.release().await;
        }
    }

    // Establish a unique post-storm exec fence, instead of mistaking an
    // unread storm receipt in stderr for acknowledgment of a sentinel.
    std::fs::write(&points, "reload-exec=pause").unwrap();
    server.signal("-USR1");
    let fence = pauses.wait("reload-exec").await;
    std::fs::write(&points, "").unwrap();
    // All old-image signal threads are held at this point. This sentinel
    // is recorded by the successor before restoration, and queues another
    // reload even if the request that reached the fence was absorbed by
    // an exec already underway.
    server.signal("-USR1");
    fence.release().await;
    server
        .wait_log("the sentinel's queued reload did not finish", |log| {
            let Some(fence) = log
                .iter()
                .enumerate()
                .filter(|(_, line)| line.contains("failpoint reload-exec: released"))
                .nth(1)
                .map(|(index, _)| index)
            else {
                return false;
            };
            let after = &log[fence + 1..];
            after
                .iter()
                .any(|line| line.contains("SIGUSR1 came during the reload"))
                && storm_reload_finished(after)
        })
        .await;
    assert!(count_logged(&server, "resumed after reload with") >= 2);
    assert!(server.is_running());
    assert_eq!(server.child.id(), server_pid);
    let client = Client::connect(&server).await;
    assert_pane_survived(&mut server, client, pane_id).await;
}

#[cfg(feature = "failpoints")]
fn storm_reload_finished(log: &[String]) -> bool {
    let Some(receipt) = log.iter().rposition(|line| line.contains("SIGUSR1 came")) else {
        return false;
    };
    // The final receipt is from successor startup, either held across the
    // fenced exec or acknowledged during paused restoration. Its queued
    // work starts AFTER this successor's initialization resume: only a
    // reload after the receipt and that reload's resume complete the burst.
    let after = &log[receipt + 1..];
    // The server's own reload: the pane provider reloads with it and says so too.
    let Some(reload) = after
        .iter()
        .position(|line| line.contains("tilrd::supervisor: reloading exe="))
    else {
        return false;
    };
    after[reload + 1..]
        .iter()
        .any(|line| line.contains("resumed after reload with"))
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn signals_during_restoration_wait_for_the_queued_reload() {
    let (mut server, _) = failing_server("supervisor-resume-ready=pause");
    let pauses = PauseController::bind(&server.dir);
    let mut client = Client::connect(&server).await;
    let pane_id = pane_with_marks(&server, &mut client).await;
    let server_pid = server.child.id();
    drop(client);

    server.signal("-USR1");
    let first = pauses.wait("supervisor-resume-ready").await;
    // The successor has handlers but has not entered its event loop. Every
    // delivered signal queues a reload. A receipt per signal also ensures
    // that no signal is still awaiting delivery when the pause is released.
    for _ in 0..150 {
        let receipts = count_logged(&server, "SIGUSR1 came: reload requested");
        // SAFETY: kill has no memory-safety preconditions.
        assert_eq!(
            unsafe { libc::kill(server_pid as libc::pid_t, libc::SIGUSR1) },
            0
        );
        server
            .wait_log("no receipt of the burst signal", |log| {
                log.iter()
                    .filter(|line| line.contains("SIGUSR1 came: reload requested"))
                    .count()
                    > receipts
            })
            .await;
    }
    first.release().await;
    let second = pauses.wait("supervisor-resume-ready").await;
    // Reaching the second successor proves the queue was consumed. The
    // first resume must not let verification race this unfinished reload.
    server.wait_logged("resumed after reload with").await;
    let premature = storm_reload_finished(&server.log.lock().unwrap());
    second.release().await;
    assert!(
        !premature,
        "initialization was mistaken for the queued reload's completion"
    );
    server
        .wait_log("the queued reload did not finish", storm_reload_finished)
        .await;
    assert!(server.is_running());
    assert_eq!(server.child.id(), server_pid);
    assert!(count_logged(&server, "resumed after reload with") >= 2);
    let client = Client::connect(&server).await;
    assert_pane_survived(&mut server, client, pane_id).await;
}

#[tokio::test]
async fn a_second_server_keeps_its_host_socket_across_a_reload() {
    let first = Server::start(&[]);
    let second = start_second(&first);
    let mut client = Client::connect(&second).await;
    let pane_id = client.open_pane().await;
    let sock = pane_sock(&second, &mut client, pane_id).await;
    assert!(
        sock.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .ends_with(&format!("-{}.sock", second.child.id())),
        "{}",
        sock.display()
    );

    let mut client = reload(&second, client).await;
    client.subscribe(pane_id).await;
    client
        .wait_for(|msg| matches!(msg, server_message::Msg::Frame(_)).then_some(()))
        .await;
    // The pane from before the reload still reaches this server's clients.
    assert_eq!(client.run(pane_id, "tilr edit kept.md").await, 0);
    let event = loop {
        if let Some(event) = client.host_events.pop_front() {
            break event;
        }
        client.next().await.expect("connection closed");
    };
    assert_eq!(event.pane_id, pane_id.to_string());
    assert!(sock.exists());
    second.wait_logged("reload").await;
}

fn age(path: &Path) {
    assert!(
        Command::new("touch")
            .args(["-t", "200001010000"])
            .arg(path)
            .status()
            .unwrap()
            .success()
    );
}

#[tokio::test]
async fn stale_state_files_are_swept_at_start() {
    let dir = Server::scratch_dir();
    let runtime = dir.join("runtime");
    std::os::unix::fs::DirBuilderExt::mode(std::fs::DirBuilder::new().recursive(true), 0o700)
        .create(runtime.join("panes"))
        .unwrap();
    let old = [
        "server-1234.state",
        ".server-1234.state.tmp",
        "panes/old.state",
        "panes/.old.state.tmp",
    ];
    let fresh = [
        "server-5678.state",
        ".server-5678.state.tmp",
        "panes/new.state",
        "panes/.new.state.tmp",
    ];
    let unrelated = ["unrelated.state", ".unrelated.state.tmp", "panes/keep.txt"];
    for name in old.iter().chain(&fresh).chain(&unrelated) {
        std::fs::write(runtime.join(name), "fixture").unwrap();
    }
    for name in old.iter().chain(&unrelated) {
        age(&runtime.join(name));
    }
    let server = Server::start_in(dir, Path::new(env!("CARGO_BIN_EXE_tilrd")), &[]);
    let mut client = Client::connect(&server).await;
    client.hello().await;
    for name in old {
        assert!(!runtime.join(name).exists(), "not swept: {name}");
    }
    for name in fresh.iter().chain(&unrelated) {
        assert!(runtime.join(name).exists(), "removed: {name}");
    }
    // The same sweep runs when a supervisor has just reloaded.
    for name in old {
        std::fs::write(runtime.join(name), "fixture").unwrap();
        age(&runtime.join(name));
    }
    let _client = reload(&server, client).await;
    for name in old {
        assert!(
            !runtime.join(name).exists(),
            "not swept after reload: {name}"
        );
    }
    for name in fresh.iter().chain(&unrelated) {
        assert!(runtime.join(name).exists(), "removed after reload: {name}");
    }
}

// ---------------------------------------------------------------------------
// bus-reload
// ---------------------------------------------------------------------------

/// The restart file is deliberately absent during the handover. Only the
/// running broker knows the two deadlines that the successor must keep.
#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_reload_keeps_revocations_and_renewal_deadlines() {
    use common::bus::{BusOptions, BusServer};
    use common::bus_rights::{
        HOUR_US, Rights, TestClock, connect, mint, participant, revoke_id, state_dir,
    };
    use tilr_bus::proto::tilr::bus::v1 as wire;
    use tilr_bus::{CallOptions, ConnectOptions, Credential, codes};

    const START: u64 = 1_795_392_000_000_000;
    let clock = TestClock::new(START);
    let server = BusServer::start(BusOptions {
        env: vec![clock.env()],
        // No instance may rewrite the restart file behind the test's back.
        bus_toml: Some(
            "[namespaces]\npane = \"panes\"\n[instances.panes]\nautostart = false\n".into(),
        ),
        ..BusOptions::default()
    });
    let owner = server.owner().await;
    let (revoked, victim) = mint(&owner, "victim", Rights::default()).await;
    revoke_id(&owner, &victim.revocation_id).await.unwrap();
    let (first, original) = mint(&owner, "web", Rights::default()).await;
    let web = participant(&server, &first, "web").await;
    clock.set(START + 20 * HOUR_US);
    let renewed: wire::RenewReply = web
        .call_typed(
            "bus.renew",
            &wire::RenewRequest::default(),
            CallOptions::default(),
        )
        .await
        .unwrap();
    let file = state_dir(&server).join("bus-revoked");
    let before = std::fs::read_to_string(&file).unwrap();
    assert!(
        before
            .lines()
            .any(|line| line.starts_with(&victim.revocation_id))
    );
    let superseded = format!(
        "{} {} renewed",
        original.revocation_id,
        original.expires_at_ms + 1000
    );
    assert!(before.lines().any(|line| line == superseded));
    std::fs::remove_file(&file).unwrap();
    server.reload().await;

    for (token, reason) in [
        (&revoked, "revoked: the token was revoked"),
        (&first, "revoked: the token was renewed"),
    ] {
        let error = connect(&server, token, ConnectOptions::new("again"))
            .await
            .unwrap_err();
        assert_eq!(error.code, codes::DENIED, "{error}");
        assert!(error.message.contains(reason), "{error}");
    }
    let renewed = Credential::from_bytes(renewed.credential);
    let _web = participant(&server, &renewed, "web").await;

    // Force a write from the restored maps, checking the precise deadlines.
    let owner = server.owner().await;
    let (_, another) = mint(&owner, "another", Rights::default()).await;
    revoke_id(&owner, &another.revocation_id).await.unwrap();
    let after = std::fs::read_to_string(file).unwrap();
    for entry in before.lines() {
        assert!(after.lines().any(|line| line == entry), "lost {entry}");
    }
}

// ---------------------------------------------------------------------------
// bus-core-services
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_reload_asked_on_the_bus_keeps_the_panes() {
    use common::bus::{BusOptions, BusServer};
    use common::bus_streams::within;
    use tilr_bus::server::{ReloadReply, ReloadRequest};

    let server = BusServer::start(BusOptions::default());
    let owner = server.owner().await;
    let pane = common::bus_panes::create(&owner, 80, 24, vec!["sleep".into(), "1000".into()]).await;
    let resumed = |lines: &[String]| {
        lines
            .iter()
            .any(|line| line.contains("resumed after reload"))
    };
    assert!(!resumed(&server.log_lines()));

    // Answered, or the connection ends with the exec before the answer goes
    // out. Either way the connection ends and the server reloads.
    let reply: Result<ReloadReply, _> =
        common::bus_services::call(&owner, "server.reload", &ReloadRequest {}).await;
    if let Err(error) = &reply {
        assert_ne!(error.code, tilr_bus::codes::DENIED, "{error}");
    }
    within(owner.closed()).await;
    server
        .wait_logged_event("no reload", |lines| resumed(lines))
        .await;
    server.wait_panes_resumed(1).await;
    let owner = server.owner().await;
    let panes = common::bus_panes::list(&owner).await;
    assert_eq!(panes.len(), 1);
    assert_eq!(
        (panes[0].pane_id.as_str(), panes[0].pid),
        (pane.pane_id.as_str(), pane.pid)
    );
}

// ---------------------------------------------------------------------------
// panes-out-of-core: the pane provider across a reload of the server
// ---------------------------------------------------------------------------

mod pane_provider {
    use super::common::bus::{BusOptions, BusServer};
    use super::common::bus_instances::wait_up;
    use super::common::bus_panes::call;
    use super::common::bus_profiles::{secure_dir, write_in};
    use tilr_bus::pane::{CreateRequest, PaneInfo};

    /// A server whose panes the built-in pane provider serves, with the profile
    /// `demo` in its configuration directory.
    pub(super) fn start(failpoints: &str) -> BusServer {
        let config = secure_dir();
        write_in(
            &config.join("profiles"),
            "demo",
            "command = [\"/bin/sh\"]\n",
            0o600,
        );
        BusServer::start(BusOptions {
            env: vec![(
                "TILR_CONFIG_DIR".into(),
                config.to_str().unwrap().to_owned(),
            )],
            failpoints: failpoints.into(),
            ..Default::default()
        })
    }

    /// The sandbox directories of the pane provider's panes are its own: a reload
    /// of the server leaves the one of a running pane, and the provider, reloading
    /// after it, removes only what no pane of its own runs for.
    #[tokio::test]
    async fn the_sandbox_directory_of_a_pane_of_the_pane_provider_outlives_a_reload_of_the_server()
    {
        let server = start("");
        let owner = server.owner().await;
        wait_up(&server, &owner, "panes").await;
        let info: PaneInfo = call(
            &owner,
            "pane.create",
            &CreateRequest {
                cols: 80,
                rows: 24,
                ..Default::default()
            },
        )
        .await
        .expect("pane.create");
        let sandbox = server.dir.join("runtime/sandbox");
        let kept = sandbox.join(&info.pane_id);
        let stale = sandbox.join("00000000-0000-4000-8000-000000000000");
        for dir in [&kept, &stale] {
            std::fs::create_dir_all(dir).unwrap();
        }
        server.reload().await;
        server
            .wait_logged(
                "sandbox: removing the leftovers of pane 00000000-0000-4000-8000-000000000000",
            )
            .await;
        assert!(kept.is_dir(), "the running pane's directory is kept");
        assert!(!stale.exists(), "the stale directory is removed");
        drop(owner);
    }
}

/// New code in the pane provider: the executable on disk is replaced and the
/// server reloads; the pane provider reloads after it into the new executable with
/// the same pid, and its pane keeps its shell.
#[tokio::test]
async fn the_pane_provider_reloads_after_the_server() {
    use common::bus::BusServer;
    use common::bus_instances::{wait_instance, wait_up};
    use common::bus_panes::{create_shell, list, raw, wait_text};
    use std::os::unix::fs::MetadataExt;
    let dir = Server::scratch_dir();
    let exe = dir.join("tilrd");
    link_executable(&exe);
    let old = std::fs::metadata(&exe).unwrap().ino();
    let server = BusServer {
        server: Server::start_in(dir, &exe, &[]),
    };
    let owner = server.owner().await;
    let provider = wait_up(&server, &owner, "panes").await;
    assert_eq!(running_executable(provider.pid), old);
    let info = create_shell(&owner).await;
    raw(&owner, &info.pane_id, "KEPT=yes\n").await.unwrap();

    let staged = exe.with_extension("new");
    link_replacement(&exe, &staged);
    std::fs::rename(&staged, &exe).unwrap();
    let new = std::fs::metadata(&exe).unwrap().ino();
    assert_ne!(new, old);
    server.reload().await;
    server
        .wait_logged("pane provider took over 1 pane(s) after a reload")
        .await;
    drop(owner);
    let owner = server.owner().await;
    let after = wait_instance(&server, &owner, "panes", "up again", |info| {
        info.state == "up"
    })
    .await;
    assert_eq!(after.pid, provider.pid, "the provider kept its pid");
    assert_eq!(
        running_executable(after.pid),
        new,
        "the provider runs the new executable"
    );
    let panes = list(&owner).await;
    assert_eq!(panes.len(), 1);
    assert_eq!(
        (panes[0].pane_id.as_str(), panes[0].pid),
        (info.pane_id.as_str(), info.pid)
    );
    raw(&owner, &info.pane_id, "echo \"kept=$KEPT\"\n")
        .await
        .unwrap();
    wait_text(&owner, &info.pane_id, |lines| {
        lines.iter().any(|line| line == "kept=yes")
    })
    .await;
}

/// The inode of the executable process `pid` runs.
fn running_executable(pid: u32) -> u64 {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(format!("/proc/{pid}/exe")).unwrap().ino()
    }
    #[cfg(not(target_os = "linux"))]
    {
        // The first text file `lsof` names is the program.
        let output = Command::new("/usr/sbin/lsof")
            .args(["-a", "-p", &pid.to_string(), "-d", "txt", "-F", "i"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix('i'))
            .expect("lsof names the program")
            .parse()
            .unwrap()
    }
}

/// The server reloads; the pane provider, told so, reloads after it with its
/// panes: the same process, the pane's shell still running, and its creator,
/// profile and sandbox kept, so that the creator may still access it.
#[tokio::test]
async fn a_pane_keeps_its_creator_and_profile_across_a_reload() {
    use common::bus_instances::{wait_instance, wait_up};
    use common::bus_panes::{call, list, raw, wait_text};
    use common::bus_rights::{Rights, mint, participant};
    use pane_provider::start;
    use tilr_bus::pane::{CreateRequest, PaneInfo};
    let server = start("");
    let owner = server.owner().await;
    let provider = wait_up(&server, &owner, "panes").await;
    let (token, _) = mint(
        &owner,
        "web",
        Rights {
            pane: vec!["profile:demo".into()],
            ..Rights::default().call(&["pane.*"])
        },
    )
    .await;
    let web = participant(&server, &token, "web").await;
    let info: PaneInfo = call(
        &web,
        "pane.create",
        &CreateRequest {
            cols: 80,
            rows: 24,
            profile: "demo".into(),
            ..Default::default()
        },
    )
    .await
    .expect("pane.create");
    assert_eq!(
        (
            info.created_by.as_str(),
            info.profile.as_str(),
            info.sandboxed
        ),
        ("token:web", "demo", false)
    );
    raw(&web, &info.pane_id, "echo before-reload\n")
        .await
        .unwrap();
    wait_text(&web, &info.pane_id, |lines| {
        lines.iter().any(|line| line == "before-reload")
    })
    .await;

    server.reload().await;
    server
        .wait_logged("pane provider took over 1 pane(s) after a reload")
        .await;
    drop((owner, web));
    let owner = server.owner().await;
    let after = wait_instance(&server, &owner, "panes", "up again", |info| {
        info.state == "up"
    })
    .await;
    assert_eq!(after.pid, provider.pid, "the provider kept its process");
    let panes = list(&owner).await;
    assert_eq!(panes.len(), 1);
    let pane = &panes[0];
    assert_eq!(pane.pane_id, info.pane_id);
    assert_eq!(pane.pid, info.pid);
    assert_eq!(
        (
            pane.created_by.as_str(),
            pane.profile.as_str(),
            pane.sandboxed
        ),
        ("token:web", "demo", false)
    );
    // The shell runs on, its screen kept, and takes input.
    wait_text(&owner, &info.pane_id, |lines| {
        lines.iter().any(|line| line == "before-reload")
    })
    .await;
    raw(&owner, &info.pane_id, "echo after-reload\n")
        .await
        .unwrap();
    wait_text(&owner, &info.pane_id, |lines| {
        lines.iter().any(|line| line == "after-reload")
    })
    .await;
    // Its creator, connected again with its token, still has it as its own.
    let web = participant(&server, &token, "web").await;
    let own = list(&web).await;
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].pane_id, info.pane_id);
    assert_eq!(own[0].pid, info.pid);
    raw(&web, &info.pane_id, "echo by-its-creator\n")
        .await
        .unwrap();
    wait_text(&web, &info.pane_id, |lines| {
        lines.iter().any(|line| line == "by-its-creator")
    })
    .await;
}

/// A reload that goes wrong in the pane provider, see `tilrd-common/src/fail.rs`.
#[cfg(feature = "failpoints")]
mod failpoints {
    use super::*;

    /// A pane provider whose successor cannot resume (its check fails) does not exec:
    /// it says `Hello` again with the old code and keeps its panes.
    #[tokio::test]
    async fn a_pane_provider_whose_successor_fails_its_check_keeps_its_panes() {
        use common::bus_instances::{wait_instance, wait_up};
        use common::bus_panes::{call, list, raw, wait_text};
        use pane_provider::start;
        use tilr_bus::pane::{CreateRequest, PaneInfo};
        let server = start("panes-resume=error");
        let owner = server.owner().await;
        let provider = wait_up(&server, &owner, "panes").await;
        let info: PaneInfo = call(
            &owner,
            "pane.create",
            &CreateRequest {
                cols: 80,
                rows: 24,
                profile: "demo".into(),
                ..Default::default()
            },
        )
        .await
        .expect("pane.create");

        server.reload().await;
        server
            .wait_logged("not reloading: the new executable could not resume")
            .await;
        drop(owner);
        let owner = server.owner().await;
        let after = wait_instance(&server, &owner, "panes", "up again", |info| {
            info.state == "up"
        })
        .await;
        assert_eq!(after.pid, provider.pid);
        let panes = list(&owner).await;
        assert_eq!(panes.len(), 1);
        assert_eq!(
            (panes[0].pane_id.as_str(), panes[0].profile.as_str()),
            (info.pane_id.as_str(), "demo")
        );
        raw(&owner, &info.pane_id, "echo still-here\n")
            .await
            .unwrap();
        wait_text(&owner, &info.pane_id, |lines| {
            lines.iter().any(|line| line == "still-here")
        })
        .await;
    }
}

/// The test stand must not give up on the startup event while the opted-in
/// probe itself is still waiting for the operating system to launch it.
#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_held_formats_launch_does_not_expire_the_stands_wait() {
    let (server, _, _) = clocked_server("");
    let pauses = PauseController::bind(&server.dir);
    std::fs::write(
        server.dir.join("failpoints"),
        "state-formats-before-startup=pause",
    )
    .unwrap();
    let startup = server.log_position();
    server.signal("-USR1");
    let probe = pauses.wait("state-formats-before-startup").await;
    server
        .wait_logged("launching state-formats successor")
        .await;
    tokio::time::pause();
    let mut started = std::pin::pin!(server.wait_formats_started(startup));
    assert!(
        tokio::time::timeout(TIMEOUT * 2, &mut started)
            .await
            .is_err(),
        "the probe is still held"
    );
    tokio::time::resume();
    probe.release().await;
    tokio::time::timeout(TIMEOUT, started).await.unwrap();
}
