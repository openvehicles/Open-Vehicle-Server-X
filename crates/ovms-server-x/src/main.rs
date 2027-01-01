// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The `ovms-server-x` binary: argument parsing, `--version`/`--help`
//! (SPEC §18), the server run loop, and the one-shot subcommands
//! (`import-perl`, `import-drupal-forum`, `forum category`).

use std::path::PathBuf;
use std::process::ExitCode;

use ovms_server_x::
  {
  import_perl,
  install_log,
  log_config_error,
  run,
  version_line,
  Config,
  CoreBackend,
  };

const HELP: &str = "\
ovms-server-x

  --config <path>   Configuration file (default ./ovms-server-x.toml)
  --version         Print the version, for example 5.0.1, plus one +<feature>
                    per built feature (SPEC section 18)
  --help            Show this help

Subcommand:

  import-perl --config <server.toml> --from mysql://user@host:port/db \
      --password-file <file> [--dry-run] [--history | --history-only [--batch-pause-ms <n>]]
                  Import a Perl server v3 database (SPEC section 18)

  import-drupal-forum --config <server.toml> --from mysql://user@host:port/db \
      --password-file <file> --redirects <out file> [--files <dir>] [--dry-run] [--live [--pid-file <file>]]
                  Import a Drupal 7 forum (feature forum, SPEC section 26.11)

  forum category add --config <file> --slug <s> --name <n> \
      [--description <d>] [--parent <slug>] [--position <n>]
                  Add a forum category (feature forum, SPEC section 26.3)
  forum category list --config <file>
                  List the forum categories
";

/// The process entry point: dispatch the parsed command, each on its own
/// Tokio runtime, and map its exit code to [`ExitCode`].
fn main() -> ExitCode
  {
  match command()
    {
    Ok(Command::Version) =>
      {
      println!("{}", version_line());
      ExitCode::SUCCESS
      }
    Ok(Command::Help) =>
      {
      println!("{HELP}");
      ExitCode::SUCCESS
      }
    Ok(Command::Run(path)) =>
      {
      let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build()
        {
        Ok(runtime) => runtime,
        Err(err) =>
          {
          log_config_error(&err.to_string());
          return ExitCode::from(1);
          }
        };
      let code = runtime.block_on(async move
        {
        // Before the config loads, so its startup WARNs are logged.
        install_log();
        match Config::load(&path)
          {
          Ok(config) => run(config, path).await,
          Err(err) =>
            {
            log_config_error(&err);
            1
            }
          }
        });
      ExitCode::from(u8::try_from(code).unwrap_or(1))
      }
    Ok(Command::Import(args)) =>
      {
      let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build()
        {
        Ok(runtime) => runtime,
        Err(err) =>
          {
          log_config_error(&err.to_string());
          return ExitCode::from(1);
          }
        };
      let code = runtime.block_on(async move
        {
        let mut out = std::io::stdout().lock();
        import_perl::run(&args, &mut out).await
        });
      ExitCode::from(code)
      }
    Ok(Command::ForumImport(args)) => forum_import(&args),
    Ok(Command::Forum(args)) => forum_category(&args),
    Err(err) =>
      {
      eprintln!("{err}");
      ExitCode::from(2)
      }
    }
  }

/// The parsed command line: a subcommand, or the server's own arguments
/// (`--config`, `--version`, `--help`).
enum Command
  {
  Run(PathBuf),
  Import(import_perl::ImportArgs),
  ForumImport(Vec<String>),
  Forum(Vec<String>),
  Version,
  Help,
  }

/// Parse `argv`: a subcommand name must come first; anything else is the
/// server's own argument list (SPEC §18).
fn command() -> Result<Command, String>
  {
  let mut args = std::env::args().skip(1);
  // The one subcommand comes first; everything else is the server's own
  // argument list (SPEC §18).
  match args.next()
    {
    Some(first) if first == "import-perl" =>
      {
      let rest: Vec<String> = args.collect();
      import_perl::parse_import_args(&rest).map(Command::Import)
      }
    Some(first) if first == "import-drupal-forum" => Ok(Command::ForumImport(args.collect())),
    Some(first) if first == "forum" => Ok(Command::Forum(args.collect())),
    first => run_command(first, args),
    }
  }

/// Parse the server's own arguments: `--config <path>` (or `--config=<path>`),
/// `--version`, `--help`; no config means the default path.
fn run_command(first: Option<String>, mut args: impl Iterator<Item = String>) -> Result<Command, String>
  {
  let mut config = None;
  let mut version = false;
  let mut help = false;
  let mut pending = first;
  loop
    {
    let arg = match pending.take()
      {
      Some(arg) => arg,
      None => match args.next()
        {
        Some(arg) => arg,
        None => break,
        },
      };
    match arg.as_str()
      {
      "--version" => version = true,
      "--help" | "-h" => help = true,
      "--config" =>
        {
        let path = args.next().ok_or_else(|| "--config needs a path".to_string())?;
        config = Some(PathBuf::from(path));
        }
      other =>
        {
        if let Some(path) = other.strip_prefix("--config=")
          {
          if path.is_empty()
            {
            return Err("--config needs a path".to_string());
            }
          config = Some(PathBuf::from(path));
          }
        else
          {
          return Err(format!("unknown argument {other}"));
          }
        }
      }
    }
  if version
    {
    return Ok(Command::Version);
    }
  if help
    {
    return Ok(Command::Help);
    }
  Ok(Command::Run(config.unwrap_or_else(|| PathBuf::from("./ovms-server-x.toml"))))
  }

/// `import-drupal-forum` (SPEC §26.11). A build without the `forum` feature
/// answers exit 2: the subcommand does not exist there.
fn forum_import(args: &[String]) -> ExitCode
  {
  #[cfg(not(feature = "forum"))]
    {
    let _ = args;
    eprintln!("import-drupal-forum: this build has no forum feature");
    ExitCode::from(2)
    }
  #[cfg(feature = "forum")]
    {
    let parsed = match ovms_server_x::import_drupal_forum::parse_import_args(args)
      {
      Ok(parsed) => parsed,
      Err(err) =>
        {
        eprintln!("import-drupal-forum: {err}");
        return ExitCode::from(2);
        }
      };
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build()
      {
      Ok(runtime) => runtime,
      Err(err) =>
        {
        log_config_error(&err.to_string());
        return ExitCode::from(1);
        }
      };
    let code = runtime.block_on(async move
      {
      let mut out = std::io::stdout().lock();
      ovms_server_x::import_drupal_forum::run(&parsed, &mut out).await
      });
    ExitCode::from(code)
    }
  }

/// `forum category add` and `forum category list` (SPEC section 26.3). There
/// is no category admin operation until stage 6, so the tree is seeded from
/// the command line. A slug already used anywhere in the tree is refused.
fn forum_category(args: &[String]) -> ExitCode
  {
  let parsed = match forum_args(args)
    {
    Ok(parsed) => parsed,
    Err(err) =>
      {
      eprintln!("{err}");
      return ExitCode::from(2);
      }
    };
  let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build()
    {
    Ok(runtime) => runtime,
    Err(err) =>
      {
      eprintln!("{err}");
      return ExitCode::from(1);
      }
    };
  let code = runtime.block_on(forum_run(parsed));
  ExitCode::from(code)
  }

struct ForumArgs
  {
  list: bool,
  config: PathBuf,
  slug: String,
  name: String,
  description: String,
  parent: Option<String>,
  position: i64,
  }

/// Parse the `forum category add|list` flags into [`ForumArgs`].
fn forum_args(args: &[String]) -> Result<ForumArgs, String>
  {
  let mut rest = args.iter().map(String::as_str);
  let category = rest.next().ok_or_else(|| "forum needs `category`".to_string())?;
  if category != "category"
    {
    return Err(format!("unknown forum command {category}"));
    }
  let action = rest.next().ok_or_else(|| "forum category needs `add` or `list`".to_string())?;
  let list = match action
    {
    "add" => false,
    "list" => true,
    other => return Err(format!("unknown forum category command {other}")),
    };
  let mut config = None;
  let mut slug = None;
  let mut name = None;
  let mut description = String::new();
  let mut parent = None;
  let mut position = 0;
  let mut pending: Option<&str> = None;
  while let Some(arg) = pending.take().or_else(|| rest.next())
    {
    let value = |rest: &mut std::iter::Map<_, _>, name: &str| rest.next().map(str::to_string).ok_or_else(|| format!("{name} needs a value"));
    match arg
      {
      "--config" => config = Some(PathBuf::from(value(&mut rest, "--config")?)),
      "--slug" => slug = Some(value(&mut rest, "--slug")?),
      "--name" => name = Some(value(&mut rest, "--name")?),
      "--description" => description = value(&mut rest, "--description")?,
      "--parent" => parent = Some(value(&mut rest, "--parent")?),
      "--position" => position = value(&mut rest, "--position")?.parse().map_err(|_| "--position needs an integer".to_string())?,
      other => return Err(format!("unknown argument {other}")),
      }
    }
  let config = config.ok_or_else(|| "--config is required".to_string())?;
  if list
    {
    return Ok(ForumArgs { list, config, slug: String::new(), name: String::new(), description, parent, position });
    }
  Ok(ForumArgs
    {
    list,
    config,
    slug: slug.ok_or_else(|| "--slug is required".to_string())?,
    name: name.ok_or_else(|| "--name is required".to_string())?,
    description,
    parent,
    position,
    })
  }

/// Run `forum category add|list` against the discuss store named by the
/// config; exit 0 on success, 1 on store/config errors or a used slug.
async fn forum_run(args: ForumArgs) -> u8
  {
  let config = match Config::load(&args.config)
    {
    Ok(config) => config,
    Err(err) =>
      {
      eprintln!("{err}");
      return 1;
      }
    };
  let engine = match config.core_db.backend
    {
    CoreBackend::Sqlite => ovms_store::Engine::Sqlite,
    CoreBackend::Mysql => ovms_store::Engine::Mysql,
    };
  let (store, _) = match ovms_store::DiscussStore::connect(engine, &config.core_db_url(), &config.core_db.password_file).await
    {
    Ok(opened) => opened,
    Err(err) =>
      {
      eprintln!("the store could not be opened: {err}");
      return 1;
      }
    };
  if args.list
    {
    let categories = match store.categories().await
      {
      Ok(rows) => rows,
      Err(err) =>
        {
        eprintln!("the categories could not be read: {err}");
        return 1;
        }
      };
    for category in &categories
      {
      let parent = category.parent_id.map(|id| id.to_string()).unwrap_or_else(|| "-".to_string());
      println!("{} {} {} {}", category.id, category.slug, parent, category.title);
      }
    return 0;
    }
  let parent_id = match &args.parent
    {
    Some(slug) => match store.category_by_slug(slug).await
      {
      Ok(Some(category)) => Some(category.id),
      Ok(None) =>
        {
        eprintln!("no category with slug {slug}");
        return 1;
        }
      Err(err) =>
        {
        eprintln!("the parent could not be read: {err}");
        return 1;
        }
      },
    None => None,
    };
  match store.add_category(&ovms_store::NewCategory
    {
    parent_id,
    slug: args.slug.clone(),
    title: args.name.clone(),
    description: args.description,
    position: args.position,
    read_only: false,
    legacy_tid: None,
    }).await
    {
    Ok(category) =>
      {
      println!("{} {}", category.id, category.slug);
      0
      }
    Err(ovms_store::StoreError::Conflict) =>
      {
      eprintln!("a category with slug {} already exists", args.slug);
      1
      }
    Err(err) =>
      {
      eprintln!("the category could not be added: {err}");
      1
      }
    }
  }
