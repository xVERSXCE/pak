//! Strict command-line parsing. Anything pak does not understand is an
//! error: a mistyped or unsupported flag must never turn into a real run.

#[derive(Debug, PartialEq)]
pub enum Cmd {
    Help,
    Version,
    Doctor,
    SetupPath,
    Outdated,
    Pins,
    Search(String),
    Install { pkg: String, dry: bool },
    Uninstall(String),
    Update { only: Option<String>, except: Vec<String>, dry: bool },
    SelfUpdate { repo: Option<String>, dry: bool },
    Pin(String),
    Unpin(String),
    SourceAdd(String),
    SourceRemove(String),
    SourceList,
}

pub fn parse(args: &[String]) -> Result<Cmd, String> {
    let mut dry = false;
    let mut repo: Option<String> = None;
    let mut except: Vec<String> = vec![];
    let mut pos: Vec<&str> = vec![];
    let mut it = args.iter().map(String::as_str);
    while let Some(a) = it.next() {
        match a {
            "--help" | "-h" => return Ok(Cmd::Help),
            "--version" | "-V" if pos.is_empty() => return Ok(Cmd::Version),
            "--dry-run" => dry = true,
            "--repo" | "--except" => {
                let v = it.next().filter(|v| !v.starts_with('-'))
                    .ok_or_else(|| format!("{a} needs a value"))?;
                if a == "--repo" { repo = Some(v.to_string()); } else { except.push(v.to_string()); }
            }
            _ if a.starts_with('-') => return Err(format!("unknown option '{a}' (see: pak help)")),
            _ => pos.push(a),
        }
    }
    let Some((&cmd, rest)) = pos.split_first() else {
        if dry || repo.is_some() || !except.is_empty() {
            return Err("missing command (see: pak help)".into());
        }
        return Ok(Cmd::Help);
    };
    let self_update = cmd == "self-update" || (cmd == "update" && rest.first() == Some(&"pak"));
    if dry && !matches!(cmd, "install" | "update" | "self-update") {
        return Err(format!("'{cmd}' has no --dry-run; nothing was changed"));
    }
    if repo.is_some() && cmd != "self-update" {
        return Err("--repo only works with self-update".into());
    }
    if !except.is_empty() && (cmd != "update" || self_update) {
        return Err("--except only works with update".into());
    }
    let none = |c: Cmd| match rest.first() {
        None => Ok(c),
        Some(x) => Err(format!("'{cmd}' takes no argument, got '{x}'")),
    };
    let one = || match rest {
        [x] => Ok(x.to_string()),
        [] => Err(format!("'{cmd}' needs a package name (see: pak help)")),
        _ => Err(format!("'{cmd}' takes exactly one argument, got {} (quote names with spaces)", rest.len())),
    };
    match cmd {
        "help" => Ok(Cmd::Help),
        "version" => none(Cmd::Version),
        "doctor" => none(Cmd::Doctor),
        "setup-path" => none(Cmd::SetupPath),
        "outdated" => none(Cmd::Outdated),
        "pins" => none(Cmd::Pins),
        "search" => Ok(Cmd::Search(one()?)),
        "install" => Ok(Cmd::Install { pkg: one()?, dry }),
        "uninstall" => Ok(Cmd::Uninstall(one()?)),
        "pin" => Ok(Cmd::Pin(one()?)),
        "unpin" => Ok(Cmd::Unpin(one()?)),
        "self-update" => none(Cmd::SelfUpdate { repo, dry }),
        "update" if self_update => match rest {
            [_] => Ok(Cmd::SelfUpdate { repo: None, dry }),
            _ => Err("'update pak' takes no further argument".into()),
        },
        "update" => Ok(Cmd::Update {
            only: if rest.is_empty() { None } else { Some(one()?) }, except, dry,
        }),
        "source" => match rest {
            [] | ["list"] => Ok(Cmd::SourceList),
            ["add", url] => Ok(Cmd::SourceAdd(url.to_string())),
            ["remove", url] => Ok(Cmd::SourceRemove(url.to_string())),
            _ => Err("usage: pak source add|remove <url> | list".into()),
        },
        _ => Err(format!("unknown command '{cmd}' (see: pak help)")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn p(s: &str) -> Result<Cmd, String> {
        parse(&s.split_whitespace().map(String::from).collect::<Vec<_>>())
    }
    #[test] fn bug01_dry_run_is_rejected_where_unsupported() {
        for c in ["uninstall gron", "pin jq", "unpin jq", "setup-path", "source add u"] {
            assert!(p(&format!("{c} --dry-run")).is_err(), "{c}");
        }
        assert_eq!(p("install jq --dry-run"), Ok(Cmd::Install { pkg: "jq".into(), dry: true }));
    }
    #[test] fn bug02_mistyped_flags_are_errors() {
        for c in ["install jq --dryrun", "update --dryrun", "update -n", "update --except"] {
            assert!(p(c).is_err(), "{c}");
        }
    }
    #[test] fn bug14_extra_arguments_are_errors() {
        for c in ["install jq gron", "uninstall a b", "update a b", "search visual studio", "doctor x"] {
            assert!(p(c).is_err(), "{c}");
        }
    }
    #[test] fn bug15_unknown_commands_and_missing_args_have_messages() {
        for c in ["bogus", "list", "info jq", "install", "uninstall", "search", "pin", "unpin", "source add"] {
            assert!(!p(c).unwrap_err().is_empty(), "{c}");
        }
        assert_eq!(p("--version"), Ok(Cmd::Version));
        assert_eq!(p(""), Ok(Cmd::Help));
        assert_eq!(p("uninstall x --help"), Ok(Cmd::Help));
    }
    #[test] fn update_forms() {
        assert_eq!(p("update pak --dry-run"), Ok(Cmd::SelfUpdate { repo: None, dry: true }));
        assert_eq!(p("update --except a --except b"),
            Ok(Cmd::Update { only: None, except: vec!["a".into(), "b".into()], dry: false }));
    }
}
