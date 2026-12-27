#!/bin/sh
# Installs the .deb the way a user would, on a clean Ubuntu or Debian, then starts the
# server and the desktop app. Changes the system: run it in a throwaway container.
#
#   docker run --rm -v "$PWD:/src" -w /src debian:12 packaging/linux/try.sh dist/ruflow_0.1.0_amd64.deb
set -eu
deb=$(realpath "$1")
export DEBIAN_FRONTEND=noninteractive

apt-get update
apt-get install -y --no-install-recommends "$deb"
echo "--- libraries that the package doesn't bring along"
if ldd /usr/bin/ruflow | grep "not found"; then exit 1; fi
ruflow --version

# Only for this test. None of these may be something that the app itself needs.
apt-get install -y --no-install-recommends curl desktop-file-utils libgl1-mesa-dri xauth xvfb
desktop-file-validate /usr/share/applications/ruflow.desktop
icon=$(sed -n 's/^Icon=//p' /usr/share/applications/ruflow.desktop)
test -s "/usr/share/icons/hicolor/48x48/apps/$icon.png"
# Container images tell dpkg to leave documentation out, so look inside the package.
for file in copyright NOTICE THIRD-PARTY-LICENSES.txt; do
    dpkg-deb --contents "$deb" | grep "/usr/share/doc/ruflow/$file\$"
done

cd "$(mktemp -d)"
ruflow server --port 5111 &
server=$!
api=http://127.0.0.1:5111/api/2.0/mlflow
curl -fsS --retry 20 --retry-delay 1 --retry-connrefused http://127.0.0.1:5111/health
curl -fsS "$api/experiments/create" -d '{"name": "try"}'
curl -fsS "$api/runs/create" -d '{"experiment_id": "1", "run_name": "first"}'
kill -INT "$server"
wait "$server"
ruflow runs list --experiment-id 1 | grep first

# RUFLOW_TOUR makes the app visit every page, save a screenshot of each, and quit.
RUFLOW_TOUR="$PWD/tour" timeout 180 xvfb-run -a -s "-screen 0 1600x1000x24" ruflow ui
ls -l tour
test "$(ls tour | wc -l)" -ge 5
# The app writes this entry only when no package is installed.
test ! -e ~/.local/share/applications/ruflow-portable.desktop
