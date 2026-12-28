//! Code for generating npm-installer.tar.gz

use axoasset::{LocalAsset, SourceFile};
use camino::{Utf8Path, Utf8PathBuf};
use cargo_dist_schema::{ArtifactId, ChecksumValue, DistManifest, GlibcVersion, TripleName};
use serde::Serialize;
use tracing::warn;

use super::InstallerInfo;
use crate::{
    backend::templates::{
        Templates, TEMPLATE_INSTALLER_NPM, TEMPLATE_INSTALLER_NPM_PACKAGE_JSON,
        TEMPLATE_INSTALLER_NPM_RUN_JS, TEMPLATE_INSTALLER_NPM_SHRINKWRAP,
    },
    config::ChecksumStyle,
    errors::DistResult,
    generate_checksum,
    platform::LibcVersion,
    DistGraph, SortedMap, SortedSet,
};

/// Info about an npm installer
#[derive(Debug, Clone, Serialize)]
pub struct NpmInstallerInfo {
    /// The name of the npm package
    pub npm_package_name: String,
    /// The version of the npm package
    pub npm_package_version: String,
    /// Short description of the package
    pub npm_package_desc: Option<String>,
    /// URL to repository
    pub npm_package_repository_url: Option<String>,
    /// URL to homepage
    pub npm_package_homepage_url: Option<String>,
    /// Short description of the package
    pub npm_package_authors: Vec<String>,
    /// Short description of the package
    pub npm_package_license: Option<String>,
    /// Array of keywords for this package
    pub npm_package_keywords: Option<Vec<String>>,
    /// Dir to build the package in
    pub package_dir: Utf8PathBuf,
    /// Generic installer info
    pub inner: InstallerInfo,
    /// Whether to write an npm-shrinkwrap.json
    pub create_shrinkwrap: bool,
}

const RUN_JS: &str = "run.js";
pub(crate) const PACKAGE_JSON: &str = "package.json";
pub(crate) const PACKAGE_LOCK: &str = "npm-shrinkwrap.json";

type PackageJsonPlatforms = SortedMap<TripleName, PackageJsonPlatform>;
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PackageJsonPlatform {
    artifact_name: ArtifactId,
    bins: SortedMap<String, String>,
    /// Left out when a real build has no checksum, which the installer treats as an error
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<PackageJsonChecksum>,
    zip_ext: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
enum PackageJsonChecksum {
    Known(ChecksumValue),
    /// Written as `null`, which tells the installer to skip verification. Fake builds need
    /// this because they checksum placeholders, not the archives the installer downloads.
    FakeBuild,
}

#[derive(Debug, Clone, Default)]
struct PlatformSummary {
    bins: SortedSet<String>,
    aliases: SortedMap<String, String>,
    platforms: PackageJsonPlatforms,
}

#[derive(Serialize, Debug, Clone)]
struct RunInfo {
    bin: String,
}

pub(crate) fn write_npm_project(
    dist: &DistGraph,
    info: &NpmInstallerInfo,
    manifest: &DistManifest,
) -> DistResult<()> {
    // First render the dir
    let templates = &dist.templates;
    let mut files = templates.render_dir_to_clean_strings(TEMPLATE_INSTALLER_NPM, info)?;
    let platforms = platforms(dist, info, manifest)?;
    mangle_run_js(templates, &platforms, &mut files)?;
    mangle_package_json(templates, info, &platforms, &mut files)?;
    if info.create_shrinkwrap {
        mangle_package_lock(templates, info, &platforms, &mut files)?;
    }
    // Finally, write the results
    let zip_dir = &info.package_dir;
    for (relpath, rendered) in files {
        LocalAsset::write_new_all(&rendered, zip_dir.join(relpath))?;
    }

    Ok(())
}

fn mangle_run_js(
    templates: &Templates,
    platforms: &PlatformSummary,
    files: &mut SortedMap<Utf8PathBuf, String>,
) -> DistResult<()> {
    // There's a run.js.j2 that we actually want to render once-per-binary, so remove this copy
    let run_js_path = Utf8Path::new(RUN_JS);
    files
        .remove(run_js_path)
        .expect("npm template didn't have a run.js!?");

    for bin in &platforms.bins {
        let filename = platforms.run_js_name_for_bin(bin);
        let info = RunInfo {
            bin: bin.to_owned(),
        };
        let contents =
            templates.render_file_to_clean_string(TEMPLATE_INSTALLER_NPM_RUN_JS, &info)?;
        files.insert(Utf8PathBuf::from(filename), contents);
    }

    Ok(())
}

fn mangle_package_lock(
    templates: &Templates,
    info: &NpmInstallerInfo,
    platforms: &PlatformSummary,
    files: &mut SortedMap<Utf8PathBuf, String>,
) -> DistResult<()> {
    let package_lock_path = Utf8Path::new(PACKAGE_LOCK);
    let orig_package_lock =
        templates.render_file_to_clean_string(TEMPLATE_INSTALLER_NPM_SHRINKWRAP, &info)?;

    // Now mangle the package.json with data we want
    let package_lock_src = SourceFile::new(PACKAGE_LOCK, orig_package_lock);
    let mut package_lock = package_lock_src.deserialize_json::<serde_json::Value>()?;

    // top-level details
    package_lock["name"] = info.npm_package_name.clone().into();
    package_lock["version"] = info.npm_package_version.clone().into();
    // info for inner root package
    // Yes, this is genuinely keyed by the empty string in the actual npm-shrinkwrap.json format.
    let root_package = &mut package_lock["packages"][""];
    root_package["name"] = info.npm_package_name.clone().into();
    root_package["version"] = info.npm_package_version.clone().into();
    if let Some(val) = info.npm_package_license.clone() {
        root_package["license"] = val.into();
    }
    // installer-specific fields
    root_package["bin"] = platforms.bins_json();

    // Commit the new package.json
    let new_package_lock = serde_json::to_string_pretty(&package_lock).expect("serde_json failed");
    files.insert(package_lock_path.to_owned(), new_package_lock);

    Ok(())
}

fn mangle_package_json(
    templates: &Templates,
    info: &NpmInstallerInfo,
    platforms: &PlatformSummary,
    files: &mut SortedMap<Utf8PathBuf, String>,
) -> DistResult<()> {
    let package_json_path = Utf8Path::new(PACKAGE_JSON);
    let orig_package_json =
        templates.render_file_to_clean_string(TEMPLATE_INSTALLER_NPM_PACKAGE_JSON, &info)?;

    // Now mangle the package.json with data we want
    let package_json_src = SourceFile::new(PACKAGE_JSON, orig_package_json);
    let mut package_json = package_json_src.deserialize_json::<serde_json::Value>()?;

    // Basic metadata
    package_json["name"] = info.npm_package_name.clone().into();
    package_json["version"] = info.npm_package_version.clone().into();
    if let Some(val) = info.npm_package_desc.clone() {
        package_json["description"] = val.into();
    }
    if let Some(val) = info.npm_package_repository_url.clone() {
        package_json["repository"] = val.into();
    }
    if let Some(val) = info.npm_package_homepage_url.clone() {
        package_json["homepage"] = val.into();
    }
    if let Some(val) = info.npm_package_license.clone() {
        package_json["license"] = val.into();
    }
    if let Some(val) = info.npm_package_keywords.clone() {
        package_json["keywords"] = val.into();
    }
    if info.npm_package_authors.len() > 1 {
        package_json["contributors"] = info.npm_package_authors.clone().into();
    } else if !info.npm_package_authors.is_empty() {
        package_json["author"] = info.npm_package_authors[0].clone().into();
    }
    // installer-specific fields
    package_json["bin"] = platforms.bins_json();
    // These two fields are "non-standard" in the package.json format, but the
    // installer expects to find them when it reads its own package.json (with `require`).
    // It's fairly normal to add random stuff to a package.json like this,
    // as it's a format that's infamously ill-defined with minimal validation.
    package_json["artifactDownloadUrls"] = info.inner.base_urls.clone().into();
    package_json["supportedPlatforms"] = platforms.platform_support_json();

    match info.inner.runtime_conditions.min_glibc_version {
        Some(LibcVersion { major, series }) => {
            package_json["glibcMinimum"] = glibc_json(major, series)
        }
        _ => {
            let default = GlibcVersion::default();
            package_json["glibcMinimum"] = glibc_json(default.major, default.series)
        }
    }

    // Commit the new package.json
    let new_package_json = serde_json::to_string_pretty(&package_json).expect("serde_json failed");
    files.insert(package_json_path.to_owned(), new_package_json);

    Ok(())
}

fn glibc_json(major: u64, series: u64) -> serde_json::Value {
    let mut map = SortedMap::<&str, u64>::new();
    map.insert("major", major);
    map.insert("series", series);

    serde_json::to_value(&map).expect("serde_json failed")
}

fn archive_checksum(
    archive: &ArtifactId,
    manifest: &DistManifest,
    dist_dir: &Utf8Path,
) -> DistResult<Option<ChecksumValue>> {
    let style = ChecksumStyle::Sha256;
    // dist records a sha256 for every archive it builds, whatever the `checksum` setting is
    let recorded = manifest
        .artifacts
        .get(archive)
        .and_then(|artifact| artifact.checksums.get(style.ext()));
    if let Some(checksum) = recorded {
        return Ok(Some(checksum.clone()));
    }
    // Custom build jobs can upload archives without a manifest that describes them
    let path = dist_dir.join(archive.as_str());
    if path.exists() {
        return generate_checksum(&style, &path).map(Some);
    }
    Ok(None)
}

fn platforms(
    dist: &DistGraph,
    info: &NpmInstallerInfo,
    manifest: &DistManifest,
) -> DistResult<PlatformSummary> {
    let mut output = PlatformSummary::default();
    for archive in &info.inner.artifacts {
        let target = archive.target_triple.clone();

        let mut bins = SortedMap::new();
        for bin in &archive.executables {
            // Add the binary
            let raw_name = bin.strip_suffix(".exe").unwrap_or(bin);
            bins.insert(raw_name.to_owned(), bin.to_owned());
            output.bins.insert(raw_name.to_owned());

            // Add any aliases for this binary
            // (Aliases need to be statically declared in npm, so this code is essentially
            // taking the union of all aliases across all platforms, which in the current
            // impl will get the same result as doing things more precisely).
            let Some(alias_map) = info.inner.bin_aliases.get(&target) else {
                continue;
            };
            let Some(aliases) = alias_map.get(bin) else {
                continue;
            };
            for alias in aliases {
                let raw_alias_name = alias.strip_suffix(".exe").unwrap_or(alias);
                output
                    .aliases
                    .insert(raw_alias_name.to_owned(), raw_name.to_owned());
            }
        }

        let sha256 = if dist.local_builds_are_lies {
            Some(PackageJsonChecksum::FakeBuild)
        } else {
            archive_checksum(&archive.id, manifest, &dist.dist_dir)?.map(PackageJsonChecksum::Known)
        };
        if sha256.is_none() {
            warn!(
                "no checksum for {}: the npm package will fail to install on {target}",
                archive.id
            );
        }
        let platform = PackageJsonPlatform {
            artifact_name: archive.id.clone(),
            bins,
            sha256,
            zip_ext: archive.zip_style.ext().to_owned(),
        };
        output.platforms.insert(target, platform);
    }
    Ok(output)
}

impl PlatformSummary {
    fn bins_json(&self) -> serde_json::Value {
        let mut bins = SortedMap::<String, String>::new();
        for bin in &self.bins {
            let path = self.run_js_name_for_bin(bin);
            bins.insert(bin.to_owned(), path);
        }
        for (alias, bin) in &self.aliases {
            let path = self.run_js_name_for_bin(bin);
            bins.insert(alias.to_owned(), path);
        }
        serde_json::to_value(&bins).expect("serde_json failed")
    }
    fn platform_support_json(&self) -> serde_json::Value {
        serde_json::to_value(&self.platforms).expect("serde_json failed")
    }
    fn run_js_name_for_bin(&self, bin: &str) -> String {
        format!("run-{bin}.js")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARCHIVE: &str = "app-x86_64-pc-windows-msvc.zip";

    fn manifest(checksums: serde_json::Value) -> DistManifest {
        serde_json::from_value(serde_json::json!({
            "artifacts": { ARCHIVE: { "kind": "executable-zip", "checksums": checksums } }
        }))
        .unwrap()
    }

    fn checksum(manifest: &DistManifest, dist_dir: &Utf8Path) -> Option<String> {
        let archive = ArtifactId::new(ARCHIVE.to_owned());
        archive_checksum(&archive, manifest, dist_dir)
            .unwrap()
            .map(|checksum| checksum.to_string())
    }

    fn dist_dir_with_archive() -> (temp_dir::TempDir, Utf8PathBuf) {
        let tmp = temp_dir::TempDir::new().unwrap();
        let dist_dir = Utf8PathBuf::from_path_buf(tmp.path().to_owned()).unwrap();
        LocalAsset::write_new("abc", dist_dir.join(ARCHIVE)).unwrap();
        (tmp, dist_dir)
    }

    fn package_json(sha256: Option<PackageJsonChecksum>) -> serde_json::Value {
        serde_json::to_value(PackageJsonPlatform {
            artifact_name: ArtifactId::new(ARCHIVE.to_owned()),
            bins: SortedMap::new(),
            sha256,
            zip_ext: ".zip".to_owned(),
        })
        .unwrap()
    }

    #[test]
    fn prefers_the_recorded_sha256() {
        let (_tmp, dist_dir) = dist_dir_with_archive();
        let manifest = manifest(serde_json::json!({ "sha256": "recorded", "sha512": "other" }));
        assert_eq!(checksum(&manifest, &dist_dir).unwrap(), "recorded");
    }

    #[test]
    fn hashes_an_archive_without_a_recorded_sha256() {
        let (_tmp, dist_dir) = dist_dir_with_archive();
        let sha256_of_abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

        let other_style = manifest(serde_json::json!({ "sha512": "other" }));
        assert_eq!(checksum(&other_style, &dist_dir).unwrap(), sha256_of_abc);

        let unlisted = serde_json::from_str("{}").unwrap();
        assert_eq!(checksum(&unlisted, &dist_dir).unwrap(), sha256_of_abc);
    }

    #[test]
    fn has_no_sha256_without_a_record_or_an_archive() {
        let tmp = temp_dir::TempDir::new().unwrap();
        let dist_dir = Utf8Path::from_path(tmp.path()).unwrap();
        assert_eq!(checksum(&manifest(serde_json::json!({})), dist_dir), None);
    }

    #[test]
    fn package_json_tells_missing_checksums_from_fake_builds() {
        assert_eq!(package_json(None).get("sha256"), None);
        assert_eq!(
            package_json(Some(PackageJsonChecksum::FakeBuild)).get("sha256"),
            Some(&serde_json::Value::Null)
        );
    }
}
