//! Read-only index of stock save slots. Do not confuse scenarios or backups with campaigns.
use crate::{
    alpha_numeric,
    config::{self, Node},
};
use std::{fs, path::Path};

#[derive(Debug)]
pub struct Save {
    pub title: String,
    pub mode: String,
    pub version: String,
    pub ut: f64,
    pub vessels: Vec<String>,
    pub compatible: bool,
    pub funds: Option<f64>,
    pub science: Option<f64>,
    pub reputation: Option<f64>,
    pub ongoing_contracts: usize,
    pub vessel_count: usize,
    pub last_write: Option<std::time::SystemTime>,
}

fn one<'a>(parent: &'a Node, name: &str) -> Result<&'a Node, String> {
    let mut nodes = parent.children(name);
    let first = nodes.next().ok_or_else(|| format!("Missing {name}"))?;
    if nodes.next().is_some() {
        return Err(format!("Duplicate {name}"));
    }
    Ok(first)
}

fn check_version(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    if parts.len() != 3 {
        return false;
    }
    let Ok(major) = parts[0].parse::<i32>() else { return false; };
    let Ok(minor) = parts[1].parse::<i32>() else { return false; };
    let Ok(rev) = parts[2].parse::<i32>() else { return false; };
    let version = (major, minor, rev);
    (0, 21, 0) <= version && version <= (1, 12, 5)
}

fn parse(text: &str, last_write: Option<std::time::SystemTime>) -> Result<Save, String> {
    let root = config::parse(text.trim_start_matches('\u{feff}'))?;
    let game = one(&root, "GAME")?;
    let flight = one(game, "FLIGHTSTATE")?;
    let flight_ut = flight
        .required("UT")?
        .parse::<f64>()
        .map_err(|_| "Invalid UT")?;
    let game_ut = game
        .required("UT")?
        .parse::<f64>()
        .map_err(|_| "Invalid UT")?;
    if !flight_ut.is_finite()
        || flight_ut < 0.
        || !game_ut.is_finite()
        || game_ut < 0.
        || (flight_ut - game_ut).abs() > flight_ut.abs().max(1.) * 1e-10
    {
        return Err("Invalid UT".into());
    }
    let vessels: Vec<String> = flight
        .children("VESSEL")
        .map(|v| {
            let field = |key| {
                v.values(key)
                    .next()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("?")
            };
            format!(
                "{}  |  {}  |  {}",
                field("name"),
                field("type"),
                field("sit")
            )
        })
        .collect();
    let version = game.required("version")?.to_string();
    let compatible = check_version(&version);
    let funds = game
        .values("funds")
        .next()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.);
    let science = game
        .values("science")
        .next()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.);
    let reputation = game
        .values("reputationPercent")
        .next()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.)
        .map(|v| v / 10.);
    let ongoing_contracts = game
        .children("ONGOINGCONTRACT")
        .count();
    let vessel_count = vessels
        .iter()
        .filter(|v| {
            let name = v.split('|').next().unwrap_or("").trim();
            name != "Flag" && name != "DeployedSciencePart"
        })
        .count();
    Ok(Save {
        title: game.required("Title")?.into(),
        mode: game.required("Mode")?.into(),
        version,
        ut: flight_ut,
        vessels,
        compatible,
        funds,
        science,
        reputation,
        ongoing_contracts,
        vessel_count,
        last_write,
    })
}

fn dotnet_ticks(time: std::time::SystemTime) -> Result<i64, String> {
    const UNIX_EPOCH_TICKS: u128 = 621_355_968_000_000_000;
    let duration = time
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "Invalid persistent.sfs timestamp")?;
    let ticks = UNIX_EPOCH_TICKS + duration.as_nanos() / 100;
    i64::try_from(ticks).map_err(|_| "Invalid persistent.sfs timestamp".into())
}

fn parse_loadmeta(
    text: &str,
    title: &str,
    persistent_last_write: Option<std::time::SystemTime>,
) -> Result<Save, String> {
    let root = config::parse(text)?;
    let stored_last_write = root
        .required("lastWriteTime")?
        .parse::<i64>()
        .map_err(|_| "Invalid lastWriteTime")?;
    let persistent_last_write = persistent_last_write
        .ok_or("Missing persistent.sfs timestamp")
        .and_then(dotnet_ticks)?;
    if stored_last_write != persistent_last_write {
        return Err("Stale load metadata".into());
    }
    root.required("missionExpansionVersion")?;
    let game_null = root
        .values("gameNull")
        .next()
        .map(str::parse::<bool>)
        .transpose()
        .map_err(|_| "Invalid gameNull")?
        .unwrap_or(false);
    if game_null {
        return Err("Save metadata has no game".into());
    }
    let ut = root
        .required("UT")?
        .parse::<f64>()
        .map_err(|_| "Invalid UT")?;
    if !ut.is_finite() || ut < 0. {
        return Err("Invalid UT".into());
    }
    let version = root.required("kspVersion")?.to_string();
    let compatible = check_version(&version);
    let parse_optional = |key: &str| -> Result<Option<f64>, String> {
        root.values(key)
            .next()
            .map(|value| {
                value
                    .parse::<f64>()
                    .map_err(|_| format!("Invalid {key}"))
                    .and_then(|value| {
                        if value.is_finite() && value >= 0. {
                            Ok(value)
                        } else {
                            Err(format!("Invalid {key}"))
                        }
                    })
            })
            .transpose()
    };
    let reputation = parse_optional("reputationPercent")?.map(|value| value / 10.);
    Ok(Save {
        title: title.into(),
        mode: root.required("gameMode")?.into(),
        version,
        ut,
        vessels: vec![],
        compatible,
        funds: parse_optional("funds")?,
        science: parse_optional("science")?,
        reputation,
        ongoing_contracts: root
            .values("ongoingContracts")
            .next()
            .map(|value| value.parse::<usize>().map_err(|_| "Invalid ongoingContracts"))
            .transpose()?
            .unwrap_or(0),
        vessel_count: root
            .values("vesselCount")
            .next()
            .map(|value| value.parse::<usize>().map_err(|_| "Invalid vesselCount"))
            .transpose()?
            .unwrap_or(0),
        last_write: Some(persistent_last_write.into()),
    })
}

#[derive(Debug, Default)]
pub struct Catalog {
    pub saves: Vec<Save>,
    pub skipped: usize,
}

pub fn scan(root: &Path) -> std::io::Result<Catalog> {
    let mut catalog = Catalog::default();
    let mut entries: Vec<(String, Save)> = Vec::new();
    let mut paths = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir()
            || matches!(
                entry
                    .file_name()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .as_str(),
                "scenarios" | "training" | "missions" | "test_missions" | ".svn"
            )
        {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let path = entry.path().join("persistent.sfs");
        let meta_path = entry.path().join("persistent.loadmeta");
        let last_write = match path.symlink_metadata() {
            Ok(meta) if meta.is_file() => meta.modified().ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            _ => {
                catalog.skipped += 1;
                continue;
            }
        };
        let save = if meta_path.is_file() {
            fs::read_to_string(&meta_path)
                .ok()
                .and_then(|text| parse_loadmeta(&text, &name, last_write).ok())
        } else {
            None
        };
        if let Some(save) = save {
            entries.push((name, save));
        } else {
            paths.push((last_write, path, last_write));
        }
    }
    paths.sort_by(|a, b| b.cmp(a));
    for (_, path, last_write) in paths {
        match fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|text| parse(&text, last_write))
        {
            Ok(save) => {
                if let Some(name) = path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) {
                    entries.push((name.to_string(), save));
                }
            }
            Err(reason) => {
                eprintln!("Skipping {}: {reason}", path.display());
                catalog.skipped += 1;
            }
        }
    }
    catalog.saves = alpha_numeric::order_by_alpha_numeric(entries, |(_, save)| &save.title)
        .into_iter()
        .map(|(_, save)| save)
        .collect();
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    const SAMPLE: &str = "GAME {\nTitle = Test\nversion = 1.12.5\nMode = SANDBOX\nUT = 42.5\nSCENARIO { VESSEL {} }\nFLIGHTSTATE {\nUT = 42.5\nVESSEL { name = Probe }\nVESSEL { name = Ship }\n}\n}";

    fn sample_loadmeta(last_write: i64, title: &str, funds: u32) -> String {
        format!(
            "vesselCount = 3\nUT = 12345.6\ngameMode = CAREER\ngameNull = False\nkspVersion = 1.12.5\nfunds = {funds}\nscience = 100\nreputationPercent = 25\nongoingContracts = 2\nmissionExpansionVersion = 1.2.0\nlastWriteTime = {last_write}\nname = {title}\n"
        )
    }

    fn make_slot(root: &Path, name: &str, persistent: &str, last_write: std::time::SystemTime) {
        let slot = root.join(name);
        fs::create_dir_all(&slot).unwrap();
        let save_path = slot.join("persistent.sfs");
        fs::write(&save_path, persistent).unwrap();
        let seconds = last_write
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let output = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!(
                    "(Get-Item -LiteralPath '{}').LastWriteTimeUtc = [DateTimeOffset]::FromUnixTimeSeconds({seconds}).UtcDateTime",
                    save_path.display()
                ),
            ])
            .output()
            .unwrap();
        assert!(output.status.success());
    }

    #[test]
    fn parse_loadmeta_extracts_flat_profile_with_persistent_timestamp() {
        let written = std::time::UNIX_EPOCH + Duration::from_secs(12345);
        let ticks = dotnet_ticks(written).unwrap();
        let meta = sample_loadmeta(ticks, "Career Save", 50000);
        let save = parse_loadmeta(&meta, "Campaign", Some(written)).unwrap();
        assert_eq!(save.title, "Campaign");
        assert_eq!(save.mode, "CAREER");
        assert_eq!(save.version, "1.12.5");
        assert_eq!(save.ut, 12345.6);
        assert!(save.compatible);
        assert_eq!(save.funds, Some(50000.0));
        assert_eq!(save.science, Some(100.0));
        assert_eq!(save.reputation, Some(2.5));
        assert_eq!(save.ongoing_contracts, 2);
        assert_eq!(save.vessel_count, 3);
        assert!(save.vessels.is_empty());
        assert_eq!(save.last_write, Some(written));
        assert!(parse_loadmeta(&meta, "Campaign", None).is_err());
        assert!(parse_loadmeta(&sample_loadmeta(ticks + 1, "Campaign", 50000), "Campaign", Some(written)).is_err());
        assert!(parse_loadmeta(&meta.replace("missionExpansionVersion = 1.2.0\n", ""), "Campaign", Some(written)).is_err());
        assert!(parse_loadmeta(&meta.replace("gameNull = False", "gameNull = True"), "Campaign", Some(written)).is_err());
    }

    #[test]
    fn only_direct_vessels_and_unambiguous_clock_are_accepted() {
        let save = parse(&format!("\u{feff}{SAMPLE}"), None).unwrap();
        assert_eq!(save.vessels.len(), 2);
        assert_eq!(save.ut, 42.5);
        assert!(save.compatible);
        for invalid in ["NaN", "inf", "-1", "42\nUT = 9"] {
            assert!(parse(&SAMPLE.replace("42.5", invalid), None).is_err());
        }
        assert!(parse(&format!("{SAMPLE}\n{SAMPLE}"), None).is_err());
    }

    #[test]
    fn version_compatibility_follows_ksp_1_12_5_rules() {
        assert!(check_version("1.12.5"));
        assert!(check_version("1.0.0"));
        assert!(check_version("0.21.0"));
        assert!(check_version("0.21.1"));
        assert!(check_version("1.12.5"));
        assert!(!check_version("1.12.6"));
        assert!(!check_version("1.13.0"));
        assert!(!check_version("2.0.0"));
        assert!(!check_version("0.20.0"));
        assert!(!check_version("0.18.3"));
        assert!(!check_version("1.12"));
        assert!(!check_version("invalid"));
    }

    #[test]
    fn profile_stats_are_parsed_from_persistent_sfs() {
        let save_text = "GAME {\nTitle = Test\nversion = 1.12.5\nMode = SANDBOX\nUT = 100.0\nfunds = 25000\nscience = 42\nreputationPercent = 15\nONGOINGCONTRACT {}\nONGOINGCONTRACT {}\nFLIGHTSTATE {\nUT = 100.0\nVESSEL { name = Probe }\nVESSEL { name = Flag }\nVESSEL { name = Ship }\n}\n}";
        let save = parse(save_text, None).unwrap();
        assert_eq!(save.funds, Some(25000.0));
        assert_eq!(save.science, Some(42.0));
        assert_eq!(save.reputation, Some(1.5));
        assert_eq!(save.ongoing_contracts, 2);
        assert_eq!(save.vessel_count, 2);
        assert!(save.last_write.is_none());
    }

    #[test]
    fn invalid_slot_does_not_hide_good_slots_or_include_training() {
        let root = std::env::temp_dir().join(format!(
            "ksp-index-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        for (dir, content) in [
            ("campaign", SAMPLE),
            ("training", SAMPLE),
            ("missions", SAMPLE),
            ("test_missions", SAMPLE),
            (".svn", SAMPLE),
            ("bad", "GAME {"),
        ] {
            fs::create_dir_all(root.join(dir)).unwrap();
            fs::write(root.join(dir).join("persistent.sfs"), content).unwrap();
        }
        let external = root.join("outside");
        fs::create_dir(&external).unwrap();
        let external_save = external.join("persistent.sfs");
        fs::write(&external_save, SAMPLE).unwrap();
        let linked_dir = root.join("linked");
        let linked_save = linked_dir.join("persistent.sfs");
        fs::create_dir(&linked_dir).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&external_save, &linked_save).ok();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&external_save, &linked_save).ok();
        let catalog = scan(&root).unwrap();
        let linked = linked_save
            .symlink_metadata()
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false);
        if linked {
            assert_eq!((catalog.saves.len(), catalog.skipped), (1, 2));
        } else {
            assert_eq!((catalog.saves.len(), catalog.skipped), (2, 1));
        }
        assert_eq!(
            fs::read_to_string(root.join("campaign/persistent.sfs")).unwrap(),
            SAMPLE
        );
        assert_eq!(fs::read_to_string(external_save).unwrap(), SAMPLE);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scan_uses_only_fresh_loadmeta_and_falls_back_without_writing() {
        let root = std::env::temp_dir().join(format!(
            "ksp-loadmeta-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let written = std::time::UNIX_EPOCH + Duration::from_secs(12345);
        let ticks = dotnet_ticks(written).unwrap();
        let mut sidecars = Vec::new();
        for (name, funds, stored_ticks) in [
            ("fresh", 50000, ticks),
            ("stale", 90000, ticks + 1),
            ("invalid", 90000, ticks),
        ] {
            make_slot(&root, name, SAMPLE, written);
            let path = root.join(name).join("persistent.loadmeta");
            let mut metadata = sample_loadmeta(stored_ticks, "Sidecar title", funds);
            if name == "invalid" {
                metadata = metadata.replace("missionExpansionVersion = 1.2.0\n", "");
            }
            fs::write(&path, metadata).unwrap();
            sidecars.push((path, fs::read(&path).unwrap()));
        }
        let before: Vec<_> = ["fresh", "stale", "invalid"]
            .map(|name| {
                let path = root.join(name).join("persistent.sfs");
                (path.clone(), fs::read(path).unwrap())
            })
            .into();

        let catalog = scan(&root).unwrap();
        let by_title: std::collections::HashMap<_, _> = catalog
            .saves
            .iter()
            .map(|save| (save.title.as_str(), save))
            .collect();
        assert_eq!(by_title.len(), 3);
        assert_eq!(by_title["fresh"].funds, Some(50000.));
        assert_eq!(by_title["fresh"].vessel_count, 3);
        assert_eq!(by_title["stale"].title, "Test");
        assert_eq!(by_title["stale"].funds, Some(25000.));
        assert_eq!(by_title["invalid"].title, "Test");
        assert_eq!(by_title["invalid"].vessel_count, 2);
        for (path, contents) in before.into_iter().chain(sidecars) {
            assert_eq!(fs::read(path).unwrap(), contents);
        }
        fs::remove_dir_all(root).unwrap();
    }
}
