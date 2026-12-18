//! JSON command-line transport for the shared agent tool catalog.
use clap::{ArgGroup, Args, Parser, Subcommand};
use meetings_tools::{Access, ToolScope};
use serde_json::{Value, json};
use std::ffi::OsString;

fn print_error(message: impl AsRef<str>, code: i32) -> i32 {
    println!("{}", json!({"error": message.as_ref()}));
    code
}
fn value(text: Option<&str>) -> Result<Value, String> {
    match text {
        None => Ok(json!({})),
        Some(text) => {
            let value: Value = serde_json::from_str(text)
                .map_err(|_| "--args must be one JSON object".to_owned())?;
            if value.is_object() {
                Ok(value)
            } else {
                Err("--args must be one JSON object".to_owned())
            }
        }
    }
}
fn schema(name: &str) -> Result<Value, String> {
    crate::mcp::tools()
        .into_iter()
        .find(|tool| tool.name == name)
        .and_then(|tool| serde_json::to_value(tool).ok())
        .ok_or_else(|| "Unknown tool. Run sidenote tools --json for the available names.".into())
}
fn usage() -> String {
    "Usage: sidenote tools --json | sidenote tool <name> --json [--args '<json>'] [--scope <scope>] | sidenote tool <name> --schema".into()
}

#[derive(Debug, Parser)]
#[command(
    name = "sidenote",
    disable_help_flag = true,
    disable_version_flag = true
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    #[command(disable_help_flag = true)]
    Tools(ToolsArgs),
    #[command(disable_help_flag = true)]
    Tool(ToolArgs),
}

#[derive(Debug, Args)]
struct ToolsArgs {
    #[arg(long, required = true)]
    json: bool,
}

#[derive(Debug, Args)]
#[command(group(
    ArgGroup::new("mode")
        .required(true)
        .args(["json", "schema"])
        .multiple(false)
))]
struct ToolArgs {
    #[arg(allow_hyphen_values = true)]
    name: String,
    #[arg(long)]
    json: bool,
    #[arg(long, allow_hyphen_values = true, conflicts_with = "schema")]
    args: Option<String>,
    #[arg(long, allow_hyphen_values = true, conflicts_with = "schema")]
    scope: Option<String>,
    #[arg(long)]
    schema: bool,
}

fn parse(fields: &[&str]) -> Result<Cli, String> {
    if fields.iter().any(|field| {
        *field == "--"
            || ["--json=", "--args=", "--scope=", "--schema="]
                .iter()
                .any(|prefix| field.starts_with(prefix))
    }) {
        return Err(usage());
    }
    let mut argv = Vec::with_capacity(fields.len() + 1);
    argv.push("sidenote");
    argv.extend_from_slice(fields);
    let cli = Cli::try_parse_from(argv).map_err(|_| usage())?;
    if let Command::Tool(tool) = &cli.command
        && fields.get(1) != Some(&tool.name.as_str())
    {
        return Err(usage());
    }
    Ok(cli)
}

/// Runs the `tools`/`tool` argv path. The first positional argument is still part of `args`.
pub fn run(args: &[OsString]) -> i32 {
    let fields: Vec<&str> = args.iter().filter_map(|a| a.to_str()).collect();
    if fields.len() != args.len() {
        return print_error("Tool CLI arguments must be UTF-8.", 2);
    }
    let parsed = parse(&fields);
    let discovery = matches!(
        &parsed,
        Ok(Cli {
            command: Command::Tools(_) | Command::Tool(ToolArgs { schema: true, .. })
        })
    );
    let _read = crate::core::ReadOnlyScope::begin(discovery);
    match parsed {
        Ok(Cli {
            command: Command::Tools(_),
        }) => match serde_json::to_string(&crate::mcp::tools()) {
            Ok(text) => {
                println!("{text}");
                0
            }
            Err(_) => print_error("Could not serialize the tool catalog.", 1),
        },
        Ok(Cli {
            command: Command::Tool(ToolArgs {
                name, schema: true, ..
            }),
        }) => match schema(&name) {
            Ok(tool) => {
                println!("{tool}");
                0
            }
            Err(message) => print_error(message, 2),
        },
        Ok(Cli {
            command: Command::Tool(ToolArgs {
                name, args, scope, ..
            }),
        }) => {
            let arguments = match value(args.as_deref()) {
                Ok(arguments) => arguments,
                Err(message) => return print_error(message, 2),
            };
            let access = match scope {
                Some(text) => match ToolScope::parse(&text) {
                    Ok(scope) => Access::scoped(scope),
                    Err(error) => return print_error(error.message(), 2),
                },
                None => Access::local_all(),
            };
            match call_json(&name, arguments, &access) {
                Ok(result) => {
                    println!("{result}");
                    0
                }
                Err(message) => print_error(message, 1),
            }
        }
        Err(message) => print_error(message, 2),
    }
}

/// Direct function used by integration tests; it is intentionally the same implementation
/// transport as argv execution, without depending on a process spawn.
pub fn call_json(name: &str, arguments: Value, access: &Access) -> Result<Value, String> {
    let _read = crate::core::ReadOnlyScope::begin(name != "propose_memory");
    crate::core::agent_tools::call_with_access(name, arguments, access)
}
