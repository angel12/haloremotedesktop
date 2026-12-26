use std::collections::BTreeMap;
use std::path::PathBuf;

pub(super) fn env_file(path: Option<&PathBuf>) -> BTreeMap<String, String> {
    let path = path.cloned().unwrap_or_else(|| {
        let home = std::env::var("HOME").expect("HOME");
        format!("{home}/.config/halo-spikes/.env").into()
    });
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| {
        panic!(
            "{} with HALO_VNC_HOST (see the probe's doc)",
            path.display()
        )
    });
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().trim_matches('"').to_owned()))
        .collect()
}
