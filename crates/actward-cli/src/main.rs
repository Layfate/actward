//! `actward`: see and approve everything your AI agent does.

mod client;
mod commands;
mod hook;
mod platform;
mod proxy;
mod wrap;

use actward_core::Source;
use actward_core::paths;
use actward_core::policy::{DEFAULT_PORT, PolicySources};
use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "actward", version, about = "See and approve everything your AI agent does.", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Proxy one stdio MCP server: `actward run --name github -- npx -y @modelcontextprotocol/server-github`
    Run {
        /// Server name used in policy rules and the dashboard.
        #[arg(long)]
        name: Option<String>,
        /// The MCP server command and its arguments, after `--`.
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Claude Code hook for built-in tools (reads the hook JSON on stdin):
    /// decides PreToolUse calls and logs PostToolUse results.
    Hook,
    /// Start the local daemon: approvals, live feed and dashboard.
    Serve {
        #[arg(long)]
        port: Option<u16>,
        /// Open the dashboard in a browser.
        #[arg(long)]
        open: bool,
    },
    /// Print (and optionally open) the dashboard URL.
    Ui {
        #[arg(long)]
        open: bool,
    },
    /// Route an agent's tools through Actward.
    Wrap {
        #[command(subcommand)]
        agent: Agent,
    },
    /// Undo `wrap`.
    Unwrap {
        #[command(subcommand)]
        agent: Agent,
    },
    /// Show the audit log.
    Logs {
        #[arg(short, long)]
        follow: bool,
        #[arg(long)]
        json: bool,
        #[arg(short = 'n', long, default_value_t = 50)]
        limit: i64,
        #[arg(long)]
        session: Option<String>,
    },
    /// Validate and explain policy.
    Policy {
        #[command(subcommand)]
        cmd: PolicyCmd,
    },
    /// Write a starter policy to ~/.actward/policy.yaml (or the project with --project).
    Init {
        #[arg(long, default_value = "balanced")]
        template: String,
        /// Write `.actward/policy.yaml` in the current directory instead.
        #[arg(long)]
        project: bool,
        #[arg(long)]
        force: bool,
    },
    /// List pinned MCP tools, or accept changed tool definitions.
    Pins {
        /// Accept the current tool definitions of this server.
        #[arg(long)]
        accept: Option<String>,
    },
    /// List this project's remembered approvals ("Always allow"), or revoke one.
    Grants {
        /// Remove the remembered approval with this id.
        #[arg(long)]
        revoke: Option<String>,
    },
    /// Check the installation.
    Doctor,
}

#[derive(Subcommand)]
enum Agent {
    /// Claude Code.
    Claude {
        /// Which config to change.
        #[arg(long, value_enum, default_value = "project")]
        scope: wrap::Scope,
        /// Command written into the config (default: this binary's absolute path).
        #[arg(long)]
        command: Option<String>,
        /// Do not install/remove the hooks for built-in tools.
        #[arg(long)]
        no_hook: bool,
        /// Show what would change without writing.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum PolicyCmd {
    /// Validate the merged policy for the current directory and print its rules.
    Check {
        /// Check a single file instead of the merged policy.
        #[arg(long)]
        file: Option<PathBuf>,
        /// Evaluate a sample call against the policy.
        #[arg(long)]
        tool: Option<String>,
        #[arg(long)]
        server: Option<String>,
        #[arg(long, value_parser = parse_source, default_value = "builtin")]
        source: Source,
        /// Arguments of the sample call, as JSON.
        #[arg(long)]
        args: Option<String>,
    },
}

fn parse_source(s: &str) -> Result<Source, String> {
    match s {
        "mcp" => Ok(Source::Mcp),
        "builtin" => Ok(Source::Builtin),
        _ => Err("expected `mcp` or `builtin`".into()),
    }
}

/// The daemon port: `ACTWARD_PORT`, else the policy setting.
pub fn daemon_port(from_policy: u16) -> u16 {
    std::env::var("ACTWARD_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(from_policy)
}

fn configured_port(cwd: &std::path::Path) -> u16 {
    let from_policy = PolicySources::for_cwd(cwd)
        .load()
        .map(|p| p.settings.daemon_port)
        .unwrap_or(DEFAULT_PORT);
    daemon_port(from_policy)
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_env("ACTWARD_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .init();
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // The hook must start fast and print nothing but its decision.
    if let Cmd::Hook = cli.command {
        return ExitCode::from(hook::main() as u8);
    }
    match real_main(cli) {
        Ok(code) => {
            // Exit directly: a pending blocking read of stdin would otherwise
            // keep the runtime alive after the proxied server has exited.
            std::process::exit(code);
        }
        Err(e) => {
            eprintln!("actward: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn real_main(cli: Cli) -> Result<i32> {
    let cwd = std::env::current_dir()?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let result = dispatch(cli, cwd, &rt);
    // Do not wait for the blocking thread that may still be reading stdin.
    rt.shutdown_background();
    result
}

fn dispatch(cli: Cli, cwd: PathBuf, rt: &tokio::runtime::Runtime) -> Result<i32> {
    match cli.command {
        Cmd::Hook => unreachable!("handled above"),
        Cmd::Run { name, command } => rt.block_on(proxy::run(proxy::RunOptions { name, command })),
        Cmd::Serve { port, open } => {
            init_tracing();
            let policy = PolicySources::for_cwd(&paths::actward_home())
                .load()
                .unwrap_or_default();
            let port = port.unwrap_or_else(|| daemon_port(policy.settings.daemon_port));
            rt.block_on(actward_daemon::serve(
                actward_daemon::ServeOptions {
                    port,
                    db_path: paths::db_path(),
                    token_path: paths::token_path(),
                    retention_days: policy.settings.retention_days,
                },
                |url| {
                    eprintln!("Actward dashboard: {url}");
                    eprintln!("Keep this running while you use your agent. Ctrl+C to stop.");
                    if open {
                        commands::open_in_browser(url);
                    }
                },
            ))?;
            Ok(0)
        }
        Cmd::Ui { open } => {
            let url = commands::dashboard_url(configured_port(&cwd))?;
            println!("{url}");
            if open {
                commands::open_in_browser(&url);
            }
            Ok(0)
        }
        Cmd::Wrap {
            agent:
                Agent::Claude {
                    scope,
                    command,
                    no_hook,
                    dry_run,
                },
        } => {
            let opts = wrap_opts(scope, command, no_hook, dry_run, cwd)?;
            let policy_path = paths::user_policy_path();
            let created = !dry_run && commands::init(&policy_path, "balanced", false)?;
            let timeout = PolicySources::for_cwd(&opts.cwd)
                .load()
                .map(|p| p.settings.ask_timeout_secs)
                .unwrap_or(120)
                + 30;
            let r = wrap::wrap(&opts, timeout)?;
            print_report(&r, dry_run, "Wrapped");
            if created {
                println!(
                    "Created starter policy {} (balanced). Edit it any time; changes apply immediately.",
                    policy_path.display()
                );
            }
            println!(
                "\nRestart Claude Code to pick up the change. Start the dashboard with `actward serve`."
            );
            println!(
                "Undo with `actward unwrap claude --scope {}`.",
                format!("{scope:?}").to_lowercase()
            );
            Ok(0)
        }
        Cmd::Unwrap {
            agent:
                Agent::Claude {
                    scope,
                    command,
                    no_hook,
                    dry_run,
                },
        } => {
            let opts = wrap_opts(scope, command, no_hook, dry_run, cwd)?;
            let r = wrap::unwrap(&opts)?;
            print_report(&r, dry_run, "Unwrapped");
            Ok(0)
        }
        Cmd::Logs {
            follow,
            json,
            limit,
            session,
        } => {
            commands::logs(follow, json, limit, session)?;
            Ok(0)
        }
        Cmd::Policy {
            cmd:
                PolicyCmd::Check {
                    file,
                    tool,
                    server,
                    source,
                    args,
                },
        } => {
            let source = if server.is_some() {
                Source::Mcp
            } else {
                source
            };
            commands::policy_check(&cwd, file, args, source, server, tool)?;
            Ok(0)
        }
        Cmd::Init {
            template,
            project,
            force,
        } => {
            let path = if project {
                paths::project_policy_path(&cwd)
            } else {
                paths::user_policy_path()
            };
            if commands::init(&path, &template, force)? {
                println!("Wrote {} ({template}).", path.display());
            } else {
                println!(
                    "{} already exists; use --force to overwrite.",
                    path.display()
                );
            }
            Ok(0)
        }
        Cmd::Pins { accept } => {
            commands::pins(accept)?;
            Ok(0)
        }
        Cmd::Grants { revoke } => {
            commands::grants(&cwd, revoke)?;
            Ok(0)
        }
        Cmd::Doctor => {
            let ok = rt.block_on(commands::doctor(&cwd, configured_port(&cwd)))?;
            Ok(if ok { 0 } else { 1 })
        }
    }
}

fn wrap_opts(
    scope: wrap::Scope,
    command: Option<String>,
    no_hook: bool,
    dry_run: bool,
    cwd: PathBuf,
) -> Result<wrap::WrapOptions> {
    let exe = match command {
        Some(c) => c,
        None => paths::normalize_path(&std::env::current_exe()?.to_string_lossy()),
    };
    Ok(wrap::WrapOptions {
        scope,
        exe,
        dry_run,
        hook: !no_hook,
        cwd,
    })
}

fn print_report(r: &wrap::Report, dry_run: bool, verb: &str) {
    let prefix = if dry_run { "(dry run) " } else { "" };
    if !r.wrapped.is_empty() {
        println!("{prefix}{verb} MCP servers: {}", r.wrapped.join(", "));
    }
    if !r.unwrapped.is_empty() {
        println!("{prefix}{verb} MCP servers: {}", r.unwrapped.join(", "));
    }
    if r.wrapped.is_empty() && r.unwrapped.is_empty() {
        println!("{prefix}No MCP servers to change.");
    }
    for (name, why) in &r.skipped {
        println!("  skipped {name}: {why}");
    }
    if let Some(h) = &r.hook {
        println!("{prefix}PreToolUse hook {h}");
    }
    for b in &r.backups {
        println!("  backup: {}", b.display());
    }
}
