# Sourced by dev.sh and test.sh: one container with the toolchain. Caches live in volumes, sources are copied in.
api=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
box=quake-api

docker image inspect quake-api-dev >/dev/null 2>&1 || docker build -t quake-api-dev - < "$api/Dockerfile"
docker container inspect $box >/dev/null 2>&1 || docker run -d --init --name $box \
  -p 127.0.0.1:8787:8787 \
  -v quake-api-cargo:/usr/local/cargo/registry -v quake-api-cache:/root/.cache -v quake-api-target:/target \
  -v quake-api-modules:/modules/node_modules -v quake-api-state:/state \
  quake-api-dev sleep infinity >/dev/null
docker start $box >/dev/null

# copy_to <name>: a fresh copy of the sources in /work/<name>. dev.sh and test.sh use different ones, so testing
# does not restart the running Worker.
copy_to() {
  docker exec $box sh -c "rm -rf /work/$1 && mkdir -p /work/$1"
  COPYFILE_DISABLE=1 tar -C "$api" --no-xattrs --exclude .git --exclude .mcp.json --exclude node_modules --exclude build --exclude .wrangler --exclude target \
    -cf - . | docker exec -i $box tar -C /work/$1 --no-same-owner -xmf -
  docker exec -w /modules $box sh -c "cp /work/$1/package.json /work/$1/package-lock.json . &&
    { cmp -s package-lock.json node_modules/.installed || { npm ci --no-audit --no-fund && cp package-lock.json node_modules/.installed; }; } &&
    ln -s /modules/node_modules /work/$1/node_modules"
}
