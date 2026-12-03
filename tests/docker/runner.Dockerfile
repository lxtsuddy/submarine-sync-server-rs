# The parity runner (PHP 8.4 CLI) with Docker's command line, so the PHP test
# scripts can run in a container and reach the stack under test through the
# host's Docker. tests/docker/e2e.sh builds it.
FROM submarine-parity-runner
COPY --from=docker:29-cli /usr/local/bin/docker /usr/local/bin/docker
COPY --from=docker:29-cli /usr/local/libexec/docker/cli-plugins/docker-compose /usr/local/libexec/docker/cli-plugins/docker-compose
