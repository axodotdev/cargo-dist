//! Tests for the checksum files we write next to artifacts

use camino::Utf8PathBuf;
use cargo_dist_schema::ChecksumValue;
use temp_dir::TempDir;

use crate::write_checksum_file;

fn write_and_read(entries: &[(&str, &str)]) -> String {
    let dir = TempDir::new().unwrap();
    let path = Utf8PathBuf::from_path_buf(dir.path().join("sha256.sum")).unwrap();
    let values: Vec<(&str, ChecksumValue)> = entries
        .iter()
        .map(|(name, sum)| (*name, ChecksumValue::new(sum.to_string())))
        .collect();
    let refs: Vec<_> = values.iter().map(|(name, sum)| (*name, &**sum)).collect();
    write_checksum_file(&refs, &path).unwrap();
    axoasset::LocalAsset::load_string(&path).unwrap()
}

#[test]
fn single_checksum_file_has_no_empty_line() {
    let contents = write_and_read(&[("app.tar.xz", "abc123")]);
    assert_eq!(contents, "abc123 *app.tar.xz\n");
}

#[test]
fn unified_checksum_file_has_no_empty_line() {
    let contents = write_and_read(&[("app.tar.xz", "abc123"), ("app.zip", "def456")]);
    assert_eq!(contents, "abc123 *app.tar.xz\ndef456 *app.zip\n");
}
