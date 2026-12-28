use super::*;

impl AppResult {
    // Runs the installer script in the system's Homebrew installation
    #[allow(unused_variables)]
    pub fn runtest_npm_installer(&self, ctx: &TestContext<Tools>) -> Result<()> {
        if !npm_runtests_enabled() {
            return Ok(());
        }

        // only do this if the formula exists
        let Some(package_tarball_path) = &self.npm_installer_package_path else {
            return Ok(());
        };
        // force the tarball path to be absolute
        let package_tarball_path = if package_tarball_path.is_relative() {
            let curdir =
                Utf8PathBuf::from_path_buf(std::env::current_dir().expect("couldn't get curdir"))
                    .expect("curdir not utf8");
            curdir.join(package_tarball_path)
        } else {
            package_tarball_path.to_owned()
        };
        // Only do this if npm and tar are installed
        let Some(tar) = &ctx.tools.tar else {
            return Ok(());
        };
        let app_name = ctx.options.npm_package_name(&self.app_name);
        let scope = ctx.options.npm_scope(&self.app_name);
        let test_name = &self.test_name;
        let bins = ctx.options.bins_with_aliases(&self.app_name, &self.bins);

        // Create/clobber a temp dir in target
        let repo_dir = &ctx.repo_dir;
        let repo_id = &ctx.repo_id;
        let parent = repo_dir.parent().unwrap();

        let tempdir = parent.join(format!("{repo_id}__{test_name}"));
        let installable_path = parent.join(format!("{repo_id}__{test_name}-npm-package.tar.gz"));
        // These tests build the package without the archives it downloads, so dist can't record
        // their checksums and the installer would rightly refuse to install them
        let skip_check = Some(serde_json::Value::Null);
        set_checksums(&package_tarball_path, &installable_path, skip_check);
        let package_tarball_path = installable_path;

        runtest_npm(
            &ctx.tools.npm,
            tar,
            &tempdir,
            &package_tarball_path,
            scope,
            app_name,
            &bins,
        )?;
        runtest_pnpm(
            &ctx.tools.npm,
            &ctx.tools.pnpm,
            &tempdir,
            &package_tarball_path,
            scope,
            app_name,
            &bins,
        )?;
        runtest_yarn(
            &ctx.tools.npm,
            &ctx.tools.yarn,
            &tempdir,
            &package_tarball_path,
            scope,
            app_name,
            &bins,
        )?;

        Ok(())
    }

    /// Checks that installing fails when the archive's checksum is wrong or missing
    pub fn runtest_npm_bad_checksums(&self, ctx: &TestContext<Tools>) {
        if !npm_runtests_enabled() {
            return;
        }
        let Some(npm) = &ctx.tools.npm else { return };
        let package = self.npm_installer_package_path.as_deref().unwrap();
        let parent = ctx.repo_dir.parent().unwrap();
        let tempdir = parent.join(format!("{}__{}", ctx.repo_id, self.test_name));
        let patched = parent.join(format!("{}-npm-package.tar.gz", self.test_name));

        let wrong = Some(serde_json::Value::from("0".repeat(64)));
        for (checksum, expected_error) in [
            (wrong, "checksum mismatch"),
            (None, "no sha256 checksum to verify"),
        ] {
            clear_tempdir(&tempdir);
            set_checksums(package, &patched, checksum);
            let error = install_tarball_package(npm, &tempdir, &patched)
                .expect_err("installed an archive with a bad checksum");
            assert!(
                error
                    .chain()
                    .any(|cause| cause.to_string().contains(expected_error)),
                "expected {expected_error:?}, got {error:?}"
            );
        }
    }
}

fn npm_runtests_enabled() -> bool {
    std::env::var(ENV_RUIN_ME)
        .map(|s| s == "npm" || s == "all")
        .unwrap_or(false)
}

fn runtest_yarn(
    npm: &Option<CommandInfo>,
    yarn: &Option<CommandInfo>,
    tempdir: &Utf8Path,
    package_tarball_path: &Utf8Path,
    scope: &str,
    app_name: &str,
    bins: &[String],
) -> Result<()> {
    let Some(npm) = npm else { return Ok(()) };
    let Some(yarn) = yarn else { return Ok(()) };

    clear_tempdir(tempdir);

    // Have yarn install/unpack the tarball to a project
    eprintln!("running yarn add...");
    let parent_package_dir = tempdir.to_owned();
    yarn_install_tarball_package(yarn, &parent_package_dir, package_tarball_path)?;

    // Run the installed app
    eprintln!("npm exec'ing installed app...");
    run_installed_package(npm, &parent_package_dir, scope, app_name, bins)?;

    Ok(())
}

fn runtest_pnpm(
    npm: &Option<CommandInfo>,
    pnpm: &Option<CommandInfo>,
    tempdir: &Utf8Path,
    package_tarball_path: &Utf8Path,
    scope: &str,
    app_name: &str,
    bins: &[String],
) -> Result<()> {
    let Some(npm) = npm else { return Ok(()) };
    let Some(pnpm) = pnpm else { return Ok(()) };

    clear_tempdir(tempdir);

    // Have pnpm install/unpack the tarball to a project
    eprintln!("running pnpm install...");
    let parent_package_dir = tempdir.to_owned();
    install_tarball_package(pnpm, &parent_package_dir, package_tarball_path)?;

    // Run the installed app
    eprintln!("npm exec'ing installed app...");
    run_installed_package(npm, &parent_package_dir, scope, app_name, bins)?;

    Ok(())
}

fn runtest_npm(
    npm: &Option<CommandInfo>,
    tar: &CommandInfo,
    tempdir: &Utf8Path,
    package_tarball_path: &Utf8Path,
    scope: &str,
    app_name: &str,
    bins: &[String],
) -> Result<()> {
    let Some(npm) = npm else { return Ok(()) };

    clear_tempdir(tempdir);

    // Have npm install/unpack the tarball to a project
    eprintln!("running npm install...");
    let parent_package_dir = tempdir.to_owned();
    install_tarball_package(npm, &parent_package_dir, package_tarball_path)?;

    // Run the installed app
    eprintln!("npm exec'ing installed app...");
    run_installed_package(npm, &parent_package_dir, scope, app_name, bins)?;

    // Now let's hop into the installed package and have it lint itself
    eprintln!("linting installed app...");
    unpack_tarball_package(tar, &parent_package_dir, package_tarball_path)?;
    let package_dir = parent_package_dir.join("package");
    lint_package(npm, &package_dir, scope, app_name)?;

    Ok(())
}

/// Copy the package with every platform's `sha256` replaced, or removed if it's `None`
fn set_checksums(src: &Utf8Path, dest: &Utf8Path, sha256: Option<serde_json::Value>) {
    use std::io::Read;

    let gz = flate2::read::GzDecoder::new(std::fs::File::open(src).unwrap());
    let mut package = tar::Archive::new(gz);
    let gz = flate2::write::GzEncoder::new(
        std::fs::File::create(dest).unwrap(),
        flate2::Compression::fast(),
    );
    let mut patched = tar::Builder::new(gz);

    for entry in package.entries().unwrap() {
        let mut entry = entry.unwrap();
        let path = entry.path().unwrap().into_owned();
        let mut header = entry.header().clone();
        let mut contents = Vec::new();
        entry.read_to_end(&mut contents).unwrap();
        if path.ends_with("package.json") {
            let mut json: serde_json::Value = serde_json::from_slice(&contents).unwrap();
            for platform in json["supportedPlatforms"]
                .as_object_mut()
                .unwrap()
                .values_mut()
            {
                let platform = platform.as_object_mut().unwrap();
                platform.remove("sha256");
                platform.extend(sha256.clone().map(|value| ("sha256".to_owned(), value)));
            }
            contents = serde_json::to_vec_pretty(&json).unwrap();
            header.set_size(contents.len() as u64);
        }
        patched
            .append_data(&mut header, path, &contents[..])
            .unwrap();
    }
    patched.into_inner().unwrap().finish().unwrap();
}

fn clear_tempdir(tempdir: &Utf8Path) {
    if tempdir.exists() {
        std::fs::remove_dir_all(tempdir).unwrap();
    }
    std::fs::create_dir_all(tempdir).unwrap();
}

fn install_tarball_package(
    npm: &CommandInfo,
    to_project: &Utf8Path,
    package_tarball_path: &Utf8Path,
) -> Result<()> {
    // Install the npm package to a project (this will automatically create one)
    npm.output_checked(|cmd| {
        cmd.current_dir(to_project)
            .arg("install")
            .arg(package_tarball_path)
    })?;
    Ok(())
}

fn yarn_install_tarball_package(
    yarn: &CommandInfo,
    to_project: &Utf8Path,
    package_tarball_path: &Utf8Path,
) -> Result<()> {
    // Purge the accursed yarn cache, which will insist that two tarballs at
    // the exact same path (over time) must ALWAYS have the same contents.
    // Without this it will actually ignore the contents of the tarball,
    // preferring its cached copy for the given file path!!!?!?!?
    yarn.output_checked(|cmd| cmd.current_dir(to_project).arg("cache").arg("clean"))?;
    // Install the npm package to a project (this will automatically create one)
    yarn.output_checked(|cmd| {
        cmd.current_dir(to_project)
            .arg("add")
            .arg(package_tarball_path)
    })?;
    Ok(())
}

fn unpack_tarball_package(
    tar: &CommandInfo,
    to_project: &Utf8Path,
    package_tarball_path: &Utf8Path,
) -> Result<()> {
    // Install the npm package to a project (this will automatically create one)
    tar.output_checked(|cmd| {
        cmd.current_dir(to_project)
            .arg("-xvf")
            .arg(package_tarball_path)
    })?;
    Ok(())
}

fn run_installed_package(
    npm: &CommandInfo,
    in_project: &Utf8Path,
    scope: &str,
    package_name: &str,
    bins: &[String],
) -> Result<()> {
    // Explicitly run each binary
    for bin in bins {
        let _version_out = npm.output_checked(|cmd| {
            cmd.current_dir(in_project)
                .arg("exec")
                .arg(format!("--package=@{scope}/{package_name}"))
                .arg("--no")
                .arg("-c")
                .arg(format!("{bin} --version"))
        })?;
    }

    // If common npx special cases apply where "just run the package" is unambiguous
    // then also check that that mode also works fine.
    if bins.len() == 1 || bins.contains(&package_name.to_owned()) {
        let _version_out = npm.output_checked(|cmd| {
            cmd.current_dir(in_project)
                .arg("exec")
                .arg(format!("@{scope}/{package_name}"))
                .arg("--no")
                .arg("--")
                .arg("--version")
        })?;
    }

    // Check that the test harness is actually working by running a nonsense binary
    let test = npm.output_checked(|cmd| {
        cmd.current_dir(in_project)
            .arg("exec")
            .arg(format!("--package=@{scope}/{package_name}"))
            .arg("--no")
            .arg("-c")
            .arg("asdasdadfakebin --version")
    });
    assert!(test.is_err());

    Ok(())
}

fn lint_package(
    npm: &CommandInfo,
    package_dir: &Utf8Path,
    _scope: &str,
    _package_name: &str,
) -> Result<()> {
    let subcommand = if package_dir.join("npm-shrinkwrap.json").exists() {
        "ci"
    } else {
        "install"
    };

    // Setup its deps
    npm.output_checked(|cmd| cmd.current_dir(package_dir).arg(subcommand))?;
    // Lint check it
    npm.output_checked(|cmd| cmd.current_dir(package_dir).arg("run").arg("fmt:check"))?;

    Ok(())
}
