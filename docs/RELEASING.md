# Releasing

`install.sh` and `submarine-sync update` install the newest `vX.Y.Z` tag, and that tag's
`docker-compose.yml` names the image `ghcr.io/lxtsuddy/submarine-sync-server-rs:X.Y.Z`. So the image
must be on ghcr.io before anyone updates: the tag's workflow pushes it.

1. Set the new version in these places:
   - `Cargo.toml` (`version = "X.Y.Z"`), then run `cargo build` so that `Cargo.lock` follows;
   - `docker-compose.yml` (both `ghcr.io/lxtsuddy/submarine-sync-server-rs:X.Y.Z`);
   - `deploy/kubernetes/base/kustomization.yaml` (`newTag: "X.Y.Z"`).

   The README and any other `deploy/` file that names the image need the new version too.
   `cargo test --test deploy_test` finds any place you missed.
2. `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (with
   `eval "$(scripts/dev-db.sh)"`), `scripts/parity.sh`.
3. Commit on `master` and push it, then run the `release` workflow by hand on that commit (Actions →
   release → Run workflow, `workflow_dispatch`): it runs the checks and suites without publishing. Tag only
   when it passes. A pushed tag is announced to every install (`submarine-sync status`) before its image
   exists, and `update` would fall back to a local build meanwhile.
   Then `git tag vX.Y.Z` and `git push origin vX.Y.Z`.
4. The `release` workflow checks the tag against `Cargo.toml`, runs `cargo test --test deploy_test` (the
   versions in the compose file and kustomization), and runs the Docker (`tests/docker/e2e.sh`),
   ops (`tests/docker/ops-test.sh`) and Kubernetes suites. Then it pushes the image for amd64 and arm64, and makes the GitHub release.
5. The first time only: on GitHub, make the package `submarine-sync-server-rs` public (Package
   settings → Change visibility), or nobody can pull it without signing in.

A release that fails after the tag was pushed: fix it, delete the tag (`git push origin :vX.Y.Z`,
`git tag -d vX.Y.Z`), and tag again. The image is pushed before the GitHub release is made, so if the last step
(`gh release create`) failed, the image is already on ghcr.io; tagging again overwrites it. If an
earlier job failed, no image was pushed.
