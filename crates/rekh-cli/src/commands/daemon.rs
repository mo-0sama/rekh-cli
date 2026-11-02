//! `daemon` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let Cmd::Daemon { action } = cmd else {
        unreachable!("dispatched by variant");
    };
    match action {
        DaemonAction::Start { foreground } => {
            if foreground {
                println!("Starting rekh daemon on {}...", root.display());
                let server = scout_daemon::server::DaemonServer::new(root)?;
                server.run()?;
            } else {
                let exe = std::env::current_exe()?;
                let child = std::process::Command::new(exe)
                    .arg("--root")
                    .arg(&root)
                    .arg("daemon")
                    .arg("start")
                    .arg("--foreground")
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()?;

                let wait_start = Instant::now();
                while wait_start.elapsed() < Duration::from_secs(2) {
                    if let Some(client) = scout_daemon::client::DaemonClient::connect(
                        &root,
                        Duration::from_millis(50),
                    ) {
                        if client.ping().unwrap_or(false) {
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                println!("rekh daemon spawned in background (pid: {}).", child.id());
            }
            Ok(ExitCode::SUCCESS)
        }
        DaemonAction::Stop => {
            if let Some(client) =
                scout_daemon::client::DaemonClient::connect(&root, Duration::from_millis(100))
            {
                // Send shutdown via client
                let _ = client.shutdown();
                println!("Daemon stopped.");
            } else {
                println!("Daemon is not running.");
            }
            Ok(ExitCode::SUCCESS)
        }
        DaemonAction::Status => {
            if let Some(client) =
                scout_daemon::client::DaemonClient::connect(&root, Duration::from_millis(50))
            {
                if client.ping().unwrap_or(false) {
                    println!("rekh daemon is running for {}", root.display());
                    return Ok(ExitCode::SUCCESS);
                }
            }
            println!("rekh daemon is not running.");
            Ok(ExitCode::SUCCESS)
        }
    }
}
