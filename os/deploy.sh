#!/usr/bin/env bash
# Builds the code as it is now (committed or not) and puts it on a Wavelet
# device over SSH.
#
#   os/deploy.sh <address of the device>
#
# On the device first: turn on SSH (Settings > Remote Control) and choose the
# Self-Deployed channel (Settings > General > Software Update). Needs the build
# folder that os/build.sh made.
set -eo pipefail

host=${1:?usage: $0 <address of the device>}
os_dir=$(cd "$(dirname "$0")" && pwd)
repo=$(dirname "$os_dir")
agl=${AGL_DIR:-$HOME/agl-vimba}

# One connection for everything, so the password is asked once.
control=$(mktemp -d)
trap 'ssh -o ControlPath="$control/s" -O exit "wavelet@$host" 2>/dev/null; rm -rf "$control"' EXIT
remote() { ssh -o ControlMaster=auto -o ControlPath="$control/s" -o ControlPersist=3600 "wavelet@$host" "$@"; }

machine=$(remote cat /usr/share/wavelet-update/machine)
case $machine in
    raspberrypi4-64) build=$agl/build-raspberrypi4 ;;
    raspberrypi5) build=$agl/build-raspberrypi5 ;;
    *) echo "Unknown device: $machine" >&2; exit 1 ;;
esac
[ -f "$build/agl-init-build-env" ] || { echo "Run os/build.sh for this device first." >&2; exit 1; }

# A throwaway commit of the working folder, kept apart from your branches: your
# files, branch and staging area are left as they are.
export GIT_INDEX_FILE=$control/index
git -C "$repo" read-tree HEAD
git -C "$repo" add -A
commit=$(git -C "$repo" commit-tree "$(git -C "$repo" write-tree)" -p HEAD -m "deploy")
unset GIT_INDEX_FILE
git -C "$repo" update-ref refs/wavelet/deploy "$commit"

version=$(git -C "$repo" describe --tags --always --dirty=-dev)

cd "$agl"
source "$build/agl-init-build-env" >/dev/null
cat > conf/wavelet-deploy.conf <<CONF
WAVELET_REF = "nobranch=1"
SRCREV:pn-wavelet = "$commit"
WAVELET_VERSION = "$version"
CONF
bitbake -R conf/wavelet-deploy.conf -c package wavelet
program=$(bitbake-getvar -q -r wavelet --value PKGDEST | tail -n 1)/wavelet/usr/bin/wavelet

echo "Sending $version to $host..."
remote 'mkdir -p deploy && rm -f /run/wavelet-deploy.result 2>/dev/null; cat > deploy/part' < "$program"
started=$(remote date +%s)
remote 'mv deploy/part deploy/wavelet'
echo "Installing (about 20 seconds)..."
answer=$(remote "for i in \$(seq 60); do
    [ -f /run/wavelet-deploy.result ] && [ \$(stat -c %Y /run/wavelet-deploy.result) -ge $started ] && break
    sleep 1
done
cat /run/wavelet-deploy.result")
echo "$answer"
[ "$answer" = ok ]
