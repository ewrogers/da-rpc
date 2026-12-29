use serde::{Deserialize, Serialize};
use std::{fs, io, path::Path};

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Settings {
    pub maps: String,
    pub launch: Launch,
}

// This is the complete request accepted by POST /clients/launch.
// Daemon options and paths must stay outside this object.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Launch {
    pub client_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fix_cursor: bool,
    pub skip_intro: bool,
    pub skip_notice: bool,
    pub allow_multiple: bool,
    pub show_items_with_alt: bool,
    pub skip_exchange_alerts: bool,
}

impl Default for Launch {
    fn default() -> Self {
        Self {
            client_path: r"C:\Dark Ages\Darkages.exe".into(),
            server: None,
            fix_cursor: false,
            skip_intro: true,
            skip_notice: false,
            allow_multiple: false,
            show_items_with_alt: false,
            skip_exchange_alerts: false,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension("tmp");
        fs::write(&temp, serde_json::to_vec_pretty(self)?)?;
        fs::rename(temp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_run_skips_intro_and_uses_the_installed_server() {
        let settings: Settings = serde_json::from_str(r#"{"launch":{}}"#).unwrap();
        let request = serde_json::to_value(settings.launch).unwrap();
        assert_eq!(
            request,
            serde_json::json!({
                "client_path": r"C:\Dark Ages\Darkages.exe",
                "skip_intro": true, "skip_notice": false, "allow_multiple": false,
                "show_items_with_alt": false, "skip_exchange_alerts": false
            })
        );
    }

    #[test]
    fn settings_round_trip_and_keep_daemon_options_local() {
        let file = std::env::temp_dir()
            .join(format!("darpc-settings-{}", std::process::id()))
            .join("tray.json");
        let mut settings = Settings::load(&file).unwrap();
        settings.maps = r"D:\Dark Ages\Maps".into();
        settings.launch.server = Some("localhost:2610".into());
        settings.save(&file).unwrap();
        settings.launch.fix_cursor = true;
        settings.launch.skip_intro = false;
        settings.save(&file).unwrap();
        assert_eq!(Settings::load(&file).unwrap(), settings);
        let request = serde_json::to_value(settings.launch).unwrap();
        assert_eq!(request["fix_cursor"], true);
        assert!(request.get("maps").is_none());
        assert_eq!(request["server"], "localhost:2610");
        fs::write(&file, "{").unwrap();
        assert!(Settings::load(&file).is_err());
        fs::remove_file(&file).unwrap();
        fs::remove_dir(file.parent().unwrap()).unwrap();
    }
}
