# Publish a release

For the maintainer. A tag such as `v0.2.0` starts the [release workflow](../.github/workflows/release.yml). It builds both programs for x86-64 and ARM64, makes a GitHub release with archives and `.deb` files, and updates the APT repository. The AUR comes after that, from an Arch Linux machine. Nix needs nothing: the flake builds what is on `main`.

## Once, before the first release

**1. A key that signs the APT repository.** Make it in a folder of its own, so it stays apart from your other keys. It has no password, because GitHub must use it alone:

```bash
mkdir -m 700 ~/seebeck-apt-key
gpg --homedir ~/seebeck-apt-key --batch --passphrase '' --quick-generate-key 'Seebeck packages' ed25519 sign never
gpg --homedir ~/seebeck-apt-key --armor --export-secret-keys
```

On GitHub, open **Settings → Secrets and variables → Actions → New repository secret**. The name is `APT_GPG_PRIVATE_KEY`, the value is everything the last command printed. Keep a safe copy of the folder: without the key, everyone who uses the repository must set it up again.

Without this secret, the release still has the `.deb` files, but there is no APT repository.

**2. An AUR account** at <https://aur.archlinux.org>, with your public SSH key (`~/.ssh/id_ed25519.pub`) in its settings. The AUR accepts packages only over SSH.

## Each release

**1. Set the version** in `Cargo.toml`, `web/package.json` and the NixOS example in `docs/INSTALLATION.md`, run `cargo check` so that `Cargo.lock` follows, commit, and push `main`.

**2. Try it without publishing.** On GitHub, open **Actions → Release → Run workflow**. This builds and packs everything and offers the files in the run, but publishes nothing.

**3. Publish it:**

```bash
git tag v0.2.3
git push origin v0.2.3
```

**4. After the first release only,** turn on the web address of the APT repository: **Settings → Pages → Deploy from a branch → `gh-pages`, `/ (root)`**.

**5. Update the AUR** when the workflow has finished:

```bash
sudo pacman -S --needed pacman-contrib
scripts/release/aur.sh ~/seebeck-aur        # look at the files, or build them with makepkg
scripts/release/aur.sh ~/seebeck-aur push
```

For a change of the packages alone, raise `pkgrel` in `packaging/aur/*/PKGBUILD` and repeat this step.
