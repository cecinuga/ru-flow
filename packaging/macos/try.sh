#!/bin/bash
# Installs the app from the .dmg the way a user would, on a clean Mac, checks what is inside,
# then uses the server and opens the app like Finder does. Leaves the screenshots in
# screenshots/. Changes the system: meant for a throwaway machine with Xcode's tools.
#
#   packaging/macos/try.sh dist/ruflow-0.1.0-macos.dmg
#
# macOS comes with bash 3.2 and BSD tools, so nothing newer is used here.
set -Eeuo pipefail
trap 'echo "failed: line $LINENO: $BASH_COMMAND" >&2' ERR

ok() { echo "ok: $*"; }
fail() { echo "failed: $*" >&2; exit 1; }
equal() { # <what> <expected> <found>
    [ "$2" = "$3" ] || fail "$1: expected '$2', found '$3'"
    ok "$1: $3"
}

# macOS has no `timeout`. Like that command, these return 124 if the time is up.
finished() { # <seconds> <process id of a child>
    local deadline=$((SECONDS + $1))
    while kill -0 "$2" 2>/dev/null; do
        if [ "$SECONDS" -ge "$deadline" ]; then
            kill -9 "$2"
            return 124
        fi
        sleep 0.2
    done
    wait "$2"
}
limit() { # <seconds> <command...>
    local seconds=$1
    shift
    "$@" &
    finished "$seconds" $!
}

[ "$(uname)" = Darwin ] || fail "this runs on macOS, found $(uname)"
[ $# -eq 1 ] || fail "expected one .dmg file, found $# arguments: $*"
[ -f "$1" ] || fail "expected a file, found nothing at $1"
name=$(basename "$1")
case $name in
    ruflow-?*-macos.dmg) ;;
    *) fail "expected the name ruflow-<version>-macos.dmg, found $name" ;;
esac
version=${name#ruflow-}
version=${version%-macos.dmg}
dmg=$(cd "$(dirname "$1")" && pwd)/$name

repository=$(cd "$(dirname "$0")/../.." && pwd)
screenshots=$repository/screenshots
home=$(cd ~ && pwd -P)
app=/Applications/ru-flow.app
exe=$app/Contents/MacOS/ruflow
resources=$app/Contents/Resources
work=$(mktemp -d)
image=$work/image
mounted=
server=
passed=

for path in "$app" "$home/mlflow.db" "$home/mlruns"; do
    [ ! -e "$path" ] || fail "expected a clean Mac, found $path (remove it yourself if you don't need it)"
done
rm -rf "$screenshots"
mkdir -p "$screenshots"

# Nobody can log in to the build machine, so show everything that helps.
finish() {
    trap - ERR
    set +e
    [ -z "$server" ] || kill "$server" 2>/dev/null
    if [ -z "$passed" ]; then
        # There may be a message from the system on the screen.
        limit 20 screencapture -x "$screenshots/screen-at-failure.png"
        sleep 5 # macOS needs a moment to write a crash report
        for log in "$work"/*.log "$home/Library/Logs/DiagnosticReports"/ruflow*; do
            if [ -s "$log" ]; then
                echo "--- $log"
                head -n 200 "$log"
            fi
        done
    fi
    pkill -f "$exe"
    [ -z "$mounted" ] || hdiutil detach "$image" -force
    [ -n "$passed" ] || exit 1
    exit 0
}
trap finish EXIT

echo "--- Trying $name on macOS $(sw_vers -productVersion), $(uname -m)"
mkdir "$image"
limit 120 hdiutil attach "$dmg" -nobrowse -readonly -mountpoint "$image" ||
    fail "expected an image that opens within 120 seconds, hdiutil said the above"
mounted=yes
ls -la "$image"
[ -d "$image/ru-flow.app" ] || fail "expected ru-flow.app in the image, found: $(ls "$image")"
equal 'the link in the image' /Applications "$(readlink "$image/Applications" || true)"
# Dragging the app onto the link.
cp -R "$image/ru-flow.app" "$image/Applications/"
for _ in 1 2 3 4 5 6 7 8 9 10; do # Spotlight may be reading the image
    if hdiutil detach "$image"; then
        mounted=
        break
    fi
    sleep 1
done
[ -z "$mounted" ] || fail 'expected to eject the image, it is still busy after 10 tries'
[ -x "$exe" ] || fail "expected a program at $exe, found: $(find "$app")"

echo '--- The program'
equal 'processor types' 'arm64 x86_64' "$(lipo -archs "$exe" | xargs -n 1 | sort | xargs)"
for arch in arm64 x86_64; do
    # Programs for old systems say it in LC_VERSION_MIN_MACOSX instead of LC_BUILD_VERSION.
    oldest=$(otool -arch "$arch" -l "$exe" | awk '
        $1 == "cmd" { cmd = $2 }
        $1 == "minos" || (cmd == "LC_VERSION_MIN_MACOSX" && $1 == "version") { print $2 }')
    equal "the oldest macOS that the $arch program runs on" 11.0 "$oldest"

    libraries=$(otool -arch "$arch" -L "$exe" | awk '/^\t/ { print $1 }')
    [ -n "$libraries" ] || fail "expected the $arch program to use system libraries, otool found none"
    foreign=$(echo "$libraries" | grep -v -e '^/usr/lib/' -e '^/System/' || true)
    [ -z "$foreign" ] || fail "expected only libraries of macOS in the $arch program, found: $foreign"
    ok "the $arch program only needs libraries of macOS"
done
equal 'ruflow --version' "ruflow $version" "$(limit 60 "$exe" --version)"

echo '--- Info.plist'
field() { /usr/libexec/PlistBuddy -c "Print :$1" "$app/Contents/Info.plist" 2>&1 || true; }
plutil -lint "$app/Contents/Info.plist"
equal CFBundleIdentifier io.github.cecinuga.ruflow "$(field CFBundleIdentifier)"
equal CFBundleName ru-flow "$(field CFBundleName)"
equal CFBundleExecutable ruflow "$(field CFBundleExecutable)"
equal CFBundleShortVersionString "$version" "$(field CFBundleShortVersionString)"
equal CFBundleVersion "$version" "$(field CFBundleVersion)"
equal LSMinimumSystemVersion 11.0 "$(field LSMinimumSystemVersion)"
equal NSHighResolutionCapable true "$(field NSHighResolutionCapable)"
icon=$(field CFBundleIconFile)
equal 'CFBundleIconFile, which may leave .icns out' ruflow "${icon%.icns}"

echo '--- Resources and signature'
iconutil --convert iconset --output "$work/ruflow.iconset" "$resources/ruflow.icns" ||
    fail "expected an icon at $resources/ruflow.icns, iconutil said the above"
largest=$(sips -g pixelWidth "$work/ruflow.iconset"/*.png |
    awk '$1 == "pixelWidth:" && $2 > largest { largest = $2 } END { print largest + 0 }')
[ "$largest" -ge 256 ] || fail "expected a picture of 256 pixels or more in the icon, the largest has $largest"
ok "the icon has pictures of up to $largest pixels"
for file in LICENSE NOTICE; do
    cmp "$repository/$file" "$resources/$file" || fail "expected the repository's $file in $resources"
    ok "it comes with $file"
done
[ -s "$resources/THIRD-PARTY-LICENSES.txt" ] ||
    fail "expected THIRD-PARTY-LICENSES.txt with text in it, found: $(ls -l "$resources")"
ok 'it comes with THIRD-PARTY-LICENSES.txt'
codesign --verify --deep --strict --verbose=2 "$app" ||
    fail 'expected a signature that codesign accepts, it said the above'
ok 'the signature is valid'

echo '--- In a terminal, without arguments'
cd "$work"
code=0
limit 30 "$exe" > help.txt 2>&1 || code=$?
cat help.txt
equal 'exit code (124: it did not stop within 30 seconds)' 2 "$code"
grep -q 'Usage: ruflow' help.txt || fail 'expected the help, found the above'
[ ! -e mlflow.db ] || fail "expected no data from printing the help, found $work/mlflow.db"

# A double click in Finder goes through LaunchServices, and so does `open`: no arguments, and / as
# working folder. RUFLOW_TOUR makes the app visit every page, save a screenshot of each, and quit.
# `open` hides the app's exit code, so what counts is what the app leaves behind.
# The downloaded app would first need "Open Anyway": browsers mark their files, build machines don't.
tour() { # <folder for the screenshots>
    local code=0 different
    : > "$work/app-output.log"
    : > "$work/app-errors.log"
    limit 180 open -W --stdout "$work/app-output.log" --stderr "$work/app-errors.log" \
        --env "RUFLOW_TOUR=$1" "$app" || code=$?
    [ "$code" -ne 124 ] ||
        fail "expected the app to quit within 180 seconds, it still runs and has saved: $(ls "$1")"
    equal 'exit code of open' 0 "$code"
    # If drawing doesn't work, there are enough files, but they are all black.
    different=$(find "$1" -maxdepth 1 -name '*.png' -exec cksum {} + |
        awk '!seen[$1]++ { n++ } END { print n + 0 }')
    [ "$different" -ge 5 ] ||
        fail "expected at least 5 different screenshots, found $different, files: $(ls -l "$1")"
    ok "the app drew its pages: $different different screenshots"
}

echo '--- From Finder, the first time'
mkdir "$screenshots/first-start"
tour "$screenshots/first-start"
cd "$home"
[ -s mlflow.db ] || fail "expected the app's data in $home/mlflow.db, found only: $(ls -A)"
ok "the data is in $home/mlflow.db"
experiments=$("$exe" experiments search)
echo "$experiments"
case $experiments in
    *" $home/mlruns/0"*) ok "artifacts go to $home/mlruns" ;;
    *) fail "expected the artifacts of the first experiment in $home/mlruns/0, found the above" ;;
esac

echo '--- The server, on the same data'
"$exe" server --port 5111 > "$work/server.log" 2>&1 &
server=$!
api=http://127.0.0.1:5111/api/2.0/mlflow
curl -fsS --max-time 10 --retry 20 --retry-delay 1 --retry-connrefused http://127.0.0.1:5111/health ||
    fail 'expected the server to answer on port 5111 within 20 seconds, curl said the above'
curl -fsS --max-time 10 "$api/experiments/create" -d '{"name": "try"}'
curl -fsS --max-time 10 "$api/runs/create" -d '{"experiment_id": "1", "run_name": "first"}'
echo
code=0
kill -INT "$server"
finished 20 "$server" || code=$?
server=
equal 'exit code of the server after Ctrl+C (124: it did not stop within 20 seconds)' 0 "$code"
runs=$("$exe" runs list --experiment-id 1)
echo "$runs"
case $runs in
    *first*) ok 'the run is in the list' ;;
    *) fail "expected the run 'first' in the list, found the above" ;;
esac

echo '--- From Finder, with data'
tour "$screenshots"

passed=yes
echo "ok: everything works"
