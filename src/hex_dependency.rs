//! Release-owned Hex installation pin and reviewed source compatibility.
use crate::hex_engine::{Feature, Support};

pub(crate) const NATIVE_FEATURES: [Feature; 6] = [
    Feature::ConfirmedStartId,
    Feature::RecorderScopedStop,
    Feature::LifecycleEvents,
    Feature::MeetingLevels,
    Feature::FinalPassProgress,
    Feature::AnnotateJson,
];

// Exact source revisions, not version ranges. The six-PR revision ends at #3467
// and contains #3425, #3427, #3428, #3465 and #3466. The pre-fix revision
// already accepts a Stop ID (#3425) but doesn't enforce it in the recorder.
const BEFORE_RECORDER_FIX: &str = "912edffc0302bb66b0586d3e9161f62504b08adc";
const SIX_PR_SOURCE: &str = "cf880cfd52dbbfab8a06407f37b6d2dae463b88f";

pub(crate) fn native_support(source: Option<&str>, feature: Feature) -> Support {
    match source {
        Some(SOURCE) => Support::Unsupported,
        Some(SIX_PR_SOURCE) => Support::Supported,
        Some(BEFORE_RECORDER_FIX) => match feature {
            Feature::LifecycleEvents | Feature::MeetingLevels | Feature::FinalPassProgress => {
                Support::Supported
            }
            _ => Support::Unsupported,
        },
        _ => Support::Unknown,
    }
}

#[cfg(any(windows, test))]
use serde::Deserialize;

#[cfg(any(windows, test))]
pub(crate) const PACKAGED: &str = include_str!("../assets/hex-dependency.json");
#[cfg(any(windows, test))]
const VERSION: &str = "0.0.0-dev-1770";
const SOURCE: &str = "4e1d826481ff101fb39b6f459beda896005ff8f4";
#[cfg(any(windows, test))]
const SIGNER: &str = "Anomaly Innovations, Inc https://anoma.ly/";
#[cfg(any(windows, test))]
const MAX_BYTES: u64 = 512 * 1024 * 1024;
#[cfg(any(windows, test))]
const INVALID: &str = "Sidenote's packaged Hex dependency is invalid.";

#[cfg(any(windows, test))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Artifact {
    pub bytes: u64,
    pub sha256: String,
}

#[cfg(any(windows, test))]
impl Artifact {
    fn valid(&self) -> bool {
        (1..=MAX_BYTES).contains(&self.bytes)
            && self.sha256.len() == 64
            && self.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
    }
}

#[cfg(any(windows, test))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Asset {
    pub installer_url: String,
    pub installer: Artifact,
    pub exe: Artifact,
    pub console: Artifact,
}

#[cfg(any(windows, test))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: String,
    source_commit: String,
    protocol: u64,
    signer: String,
    windows_x86_64: Asset,
    windows_aarch64: Asset,
}

#[cfg(any(windows, test))]
pub(crate) struct HexDependency {
    pub version: String,
    pub signer: String,
    pub asset: Asset,
}

#[cfg(any(windows, test))]
pub(crate) fn select_asset(manifest: &str, arch: &str) -> Result<HexDependency, &'static str> {
    let pin: Manifest = serde_json::from_str(manifest).map_err(|_| INVALID)?;
    if pin.version != VERSION
        || pin.source_commit != SOURCE
        || pin.protocol != crate::hex_engine::PROTOCOL
        || pin.signer != SIGNER
    {
        return Err(INVALID);
    }
    for asset in [&pin.windows_x86_64, &pin.windows_aarch64] {
        if ![&asset.installer, &asset.exe, &asset.console]
            .into_iter()
            .all(Artifact::valid)
            || asset.installer_url != installer_url(&asset.installer.sha256)
        {
            return Err(INVALID);
        }
    }
    let asset = match arch {
        "x86_64" => pin.windows_x86_64,
        "aarch64" => pin.windows_aarch64,
        _ => return Err("This PC needs a different Hex installer. Use the download page."),
    };
    Ok(HexDependency {
        version: pin.version,
        signer: pin.signer,
        asset,
    })
}

#[cfg(any(windows, test))]
fn installer_url(sha256: &str) -> String {
    format!("https://anoma.ly/release/hex/files/{sha256}/HexSetup.exe")
}

#[cfg(test)]
pub(crate) fn fixture() -> serde_json::Value {
    use serde_json::json;
    let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let def = "cb8379ac2098aa165029e3938a51da0bcecfc008fd6795f401178647f96c5b34";
    let ghi = "50ae61e841fac4e8f9e40baf2ad36ec868922ea48368c18f9535e47db56dd7fb";
    let asset = json!({
        "installer_url": installer_url(abc),
        "installer": {"bytes": 3, "sha256": abc},
        "exe": {"bytes": 3, "sha256": def},
        "console": {"bytes": 3, "sha256": ghi},
    });
    json!({
        "version": VERSION, "source_commit": SOURCE, "protocol": crate::hex_engine::PROTOCOL, "signer": SIGNER,
        "windows_x86_64": asset, "windows_aarch64": asset
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn exact_selection_refuses_other_hex_builds() {
        assert!(select_asset(&fixture().to_string(), "x86_64").is_ok());
        for version in ["0.0.0-dev-1771", "3.5.2", "../../other"] {
            let mut pin = fixture();
            pin["version"] = json!(version);
            let result = select_asset(&pin.to_string(), "x86_64");
            assert!(result.is_err(), "admitted {version}");
        }
    }

    #[test]
    fn packaged_pin_selects_only_the_requested_architecture() {
        let x64 = select_asset(PACKAGED, "x86_64").unwrap();
        let arm64 = select_asset(PACKAGED, "aarch64").unwrap();
        assert_eq!(x64.version, VERSION);
        assert_eq!(x64.signer, SIGNER);
        assert_eq!(x64.asset.installer.bytes, 26_672_568);
        assert_eq!(arm64.asset.installer.bytes, 23_608_136);
        assert_ne!(x64.asset.installer.sha256, arm64.asset.installer.sha256);
        assert!(select_asset(PACKAGED, "x86").is_err());
    }

    #[test]
    fn metadata_requires_approved_source_protocol_signer_url_sizes_and_hashes() {
        for (field, bad) in [
            ("/source_commit", json!("other")),
            ("/protocol", json!(7)),
            ("/signer", json!("wrong publisher")),
            (
                "/windows_x86_64/installer_url",
                json!("https://example.com/HexSetup.exe"),
            ),
        ] {
            let mut pin = fixture();
            *pin.pointer_mut(field).unwrap() = bad;
            assert!(select_asset(&pin.to_string(), "x86_64").is_err(), "{field}");
        }
        for file in ["installer", "exe", "console"] {
            for (field, bad) in [
                ("sha256", json!(null)),
                ("sha256", json!("bad")),
                ("bytes", json!(0)),
                ("bytes", json!(MAX_BYTES + 1)),
            ] {
                let mut pin = fixture();
                pin["windows_x86_64"][file][field] = bad;
                let result = select_asset(&pin.to_string(), "x86_64");
                assert!(result.is_err(), "{file}.{field}");
            }
        }
    }
}
