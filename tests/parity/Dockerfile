FROM php:8.4-cli-trixie
RUN set -eux; \
    apt-get update; apt-get install -y --no-install-recommends openssl; rm -rf /var/lib/apt/lists/*; \
    docker-php-ext-install pdo_mysql
