#!/bin/sh
# Installs the snap, starts the server and opens the desktop app, all inside the
# sandbox. Needs a system with snapd and sudo. Usage: snap/try.sh ruflow_0.1.0_amd64.snap
set -eu
sudo snap install --dangerous "$1" # "dangerous" only means: a local file, not from the store
snap connections ruflow
ruflow --version

# The sandbox can only see the visible part of the home folder.
work="$HOME/ruflow-try"
mkdir -p "$work"
cd "$work"
ruflow server --port 5112 &
server=$!
api=http://127.0.0.1:5112/api/2.0/mlflow
curl -fsS --retry 20 --retry-delay 1 --retry-connrefused http://127.0.0.1:5112/health
curl -fsS "$api/experiments/create" -d '{"name": "try"}'
curl -fsS "$api/runs/create" -d '{"experiment_id": "1", "run_name": "first"}'
kill -INT "$server"
wait "$server"
ruflow runs list --experiment-id 1 | grep first

# RUFLOW_TOUR makes the app visit every page, save a screenshot of each, and quit.
RUFLOW_TOUR="$work/tour" timeout 180 xvfb-run -a -s "-screen 0 1600x1000x24" ruflow ui
ls -l tour
test "$(ls tour | wc -l)" -ge 5

echo "--- what the applications menu shows"
entry=/var/lib/snapd/desktop/applications/ruflow_ruflow.desktop
cat "$entry"
test -s "$(sed -n 's/^Icon=//p' "$entry")"
