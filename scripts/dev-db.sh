#!/usr/bin/env bash
# Start (or reuse) the development/test Postgres on localhost:55432.
set -euo pipefail
NAME=miackalvin-pg
if docker ps --format '{{.Names}}' | grep -qx "$NAME"; then
  echo "postgres already running"; exit 0
fi
if docker ps -a --format '{{.Names}}' | grep -qx "$NAME"; then
  docker start "$NAME" >/dev/null
else
  docker run -d --name "$NAME" -e POSTGRES_PASSWORD=miackalvin -e POSTGRES_USER=miackalvin \
    -e POSTGRES_DB=miackalvin -p 55432:5432 postgres:17-alpine >/dev/null
fi
for _ in $(seq 1 30); do
  docker exec "$NAME" pg_isready -U miackalvin >/dev/null 2>&1 && { echo "postgres ready on :55432"; exit 0; }
  sleep 1
done
echo "postgres failed to start" >&2; exit 1
