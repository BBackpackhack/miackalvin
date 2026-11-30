#!/usr/bin/env bash
# Drop all integration-test databases (t_<uuid>).
set -euo pipefail
export PGPASSWORD=miackalvin
psql -h localhost -p 55432 -U miackalvin -d miackalvin -Atc "SELECT datname FROM pg_database WHERE datname LIKE 't\_%'" |
  while read -r db; do psql -h localhost -p 55432 -U miackalvin -d miackalvin -qc "DROP DATABASE IF EXISTS \"$db\" WITH (FORCE)"; done
echo "cleaned"
