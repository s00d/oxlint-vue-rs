# The extension's integration tests on Linux under xvfb: the server built from the repository, VS Code
# downloaded by @vscode/test-electron. Used by `npm run test:docker` (test/docker/run.sh).
FROM rust:1-bookworm
COPY --from=node:22-bookworm-slim /usr/local/bin/node /usr/local/bin/node
COPY --from=node:22-bookworm-slim /usr/local/lib/node_modules /usr/local/lib/node_modules
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
 && ln -s ../lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx \
 && apt-get update \
 && apt-get install -y --no-install-recommends xvfb xauth libnss3 libgtk-3-0 libxkbfile1 libsecret-1-0 libgbm1 \
    libasound2 libxss1 libdrm2 libxshmfence1 libxcomposite1 libxdamage1 libxrandr2 libatk-bridge2.0-0 libcups2 \
 && rm -rf /var/lib/apt/lists/*
