use sha2::{Digest, Sha256};

/// The installer refuses a `qc` that does not match the checksum written in it, so the two
/// files must change together.
#[test]
fn installer_has_the_checksum_of_qc() {
    let installer = include_str!("../scripts/install.sh");
    let expected = installer
        .lines()
        .find_map(|line| line.strip_prefix("QC_SHA256="));
    let actual: String = Sha256::digest(include_bytes!("../scripts/qc"))
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(
        expected,
        Some(actual.as_str()),
        "scripts/qc changed: update QC_SHA256 in scripts/install.sh"
    );
}
