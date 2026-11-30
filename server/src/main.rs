use anyhow::Result;
use squire_server::{http, store::HomeInUse};

fn print_help() {
    println!("squire {}", env!("CARGO_PKG_VERSION"));
    println!("Personal agent with a local chat UI and hosted Remote Access.");
    println!();
    println!("USAGE:");
    println!("    squire [FLAGS]");
    println!();
    println!("Starts Squire and opens it in your browser.");
    println!();
    println!("COMMANDS:");
    println!("    stop                Gracefully stop a running Squire instance");
    println!("    update              Check for and install the latest Squire release");
    println!("      --check           Only print whether a newer release is available");
    println!("    service install     Keep Squire running in the background, also after restarts");
    println!("    service uninstall   Stop the background service and remove it");
    println!("    service status      Show whether the service is running");
    println!("    auth login          Sign in to your Squire account (starts Squire if needed)");
    println!("    auth status         Show whether this installation is signed in");
    println!("    auth logout         Sign out of this installation");
    println!();
    println!("    remote status       Show this installation's identity");
    println!("    remote invite       Create a ten-minute pairing invitation");
    println!("    remote pair         Paste a pairing string; signs in, keeps Squire running as a");
    println!("                        service and turns on Remote Access");
    println!("      --allow-ssh       Also let paired devices open SSH here");
    println!("    remote list         List trusted, pinned and pending devices");
    println!("    remote unpair <id>  Remove a device by fingerprint or name");
    println!("    remote enable       Turn Remote Access on");
    println!("    remote disable      Turn Remote Access off");
    println!("    remote ssh-allow    Let paired devices open SSH here");
    println!("    remote ssh-deny     Stop SSH from paired devices and end open sessions");
    println!("    remote ssh-setup    Let ssh, scp and editors reach <device>.squire");
    println!();
    println!("    ssh <device>        Open SSH on a paired device (needs OpenSSH's ssh)");
    println!(
        "    action …            Inspect or invoke Plugin Actions inside a Squire shell session"
    );
    println!();
    println!("FLAGS:");
    println!("        --no-browser    Start without opening the browser");
    println!("    -h, --help          Print this help message");
    println!("    -V, --version       Print version information");
    println!();
    println!("The server reads settings from ~/.squire/settings.json");
    println!("unless SQUIRE_HOME is set. The local web UI uses");
    println!("port 4296 by default.");
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Kernel lock helper contract for the managed browser runtime: the
    // vendored `driver.cjs` spawns `<helper> --internal-lock <file>`, waits
    // for `locked` on stdout, and ends stdin to release. Ownership comes only
    // from kernel file locks; file contents are never consulted.
    if args.first().is_some_and(|arg| arg == "--internal-lock") {
        let Some(path) = args.get(1).map(std::path::PathBuf::from) else {
            eprintln!("internal lock path is required");
            std::process::exit(2);
        };
        let code = squire_server::wasm_locks::run_internal_lock(&path)?;
        std::process::exit(code);
    }
    if args.first().is_some_and(|arg| arg == "stop") {
        let code = squire_server::cli::stop().unwrap_or_else(|error| {
            eprintln!("error: {error:#}");
            1
        });
        std::process::exit(code);
    }
    if args.first().is_some_and(|arg| arg == "update") {
        let code = squire_server::update::run_cli(&args[1..]).unwrap_or_else(|error| {
            eprintln!("error: {error:#}");
            1
        });
        std::process::exit(code);
    }
    if args.first().is_some_and(|arg| arg == "service") {
        let code = squire_server::service::run(&args[1..]).unwrap_or_else(|error| {
            eprintln!("error: {error:#}");
            1
        });
        std::process::exit(code);
    }
    if args.first().is_some_and(|arg| arg == "remote") {
        return squire_server::cli::remote::run(&args[1..]);
    }
    if args.first().is_some_and(|arg| arg == "ssh") {
        let code = squire_server::cli::ssh_cli::run(&args[1..]).unwrap_or_else(|error| {
            eprintln!("error: {error:#}");
            1
        });
        std::process::exit(code);
    }
    if args.first().is_some_and(|arg| arg == "auth") {
        return squire_server::cli::auth::run(&args[1..]);
    }
    if args.first().is_some_and(|arg| arg == "action") {
        let code = squire_server::cli::action::run(&args[1..]);
        std::process::exit(code);
    }
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("squire {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print_help();
        return Ok(());
    }
    let mut open_browser = true;
    let mut restart_wait = false;
    for arg in &args {
        match arg.as_str() {
            "--no-browser" => open_browser = false,
            "--restart-wait" => restart_wait = true,
            other => {
                eprintln!("error: unknown argument `{other}`");
                eprintln!();
                print_help();
                std::process::exit(2);
            }
        }
    }

    let _ = dotenvy::dotenv();
    #[cfg(unix)]
    if let Ok(paths) = squire_server::storage::StoragePaths::resolve() {
        squire_server::storage::use_writable_cache_home(&paths);
    }
    if restart_wait {
        if let Ok(paths) = squire_server::storage::StoragePaths::resolve() {
            // Allow more than `squire stop`'s 25s graceful shutdown window so
            // slow shutdowns finish releasing the home lock before we start.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while std::time::Instant::now() < deadline {
                if !squire_server::store::home_in_use(&paths).unwrap_or(false) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            if squire_server::store::home_in_use(&paths).unwrap_or(false) {
                eprintln!(
                    "error: previous Squire instance did not release {} within 30 seconds",
                    paths.squire_home.display()
                );
            }
        }
    }
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let config = squire_server::config::Config::load()?;
            let port = config.web_port;
            let settings = config.storage.squire_home.join("settings.json");
            // The home lock, not the port, says whether Squire is running:
            // taking it is atomic, so two launches at once cannot both start.
            let state = match squire_server::state::AppState::from_config(config) {
                Ok(state) => state,
                Err(error) if error.downcast_ref::<HomeInUse>().is_some() => {
                    let url = http::ui_url(port);
                    println!("Squire is already running at {url}");
                    if open_browser && squire_server::local_open::open_url(&url) {
                        println!("Opened it in your browser.");
                    }
                    return Ok(());
                }
                Err(error) => return Err(error),
            };
            squire_server::first_run::start(&state)?;
            state.agent.schedule_catalog_refresh();
            squire_server::plugins::schedule_mcp_startup_refresh(&state);
            state.mcp_runtime.clone().spawn_idle_eviction();
            state.acp.clone().spawn_idle_eviction();
            match http::serve(state, open_browser).await {
                Ok(true) => std::process::exit(squire_server::service::RESTART_EXIT_CODE),
                Ok(false) => Ok(()),
                Err(error)
                    if error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|error| error.kind() == std::io::ErrorKind::AddrInUse) =>
                {
                    eprintln!("error: another program is using port {port}, which Squire needs.");
                    eprintln!(
                        "Close that program, or set a different `ports.web` in {}.",
                        settings.display()
                    );
                    std::process::exit(1);
                }
                Err(error) => Err(error),
            }
        })
}
