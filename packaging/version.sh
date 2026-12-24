#!/bin/sh
# Prints `version=<the version in Cargo.toml>`. On a tag, first checks that the tag
# names that version: v0.1.0, or v0.1 for short.
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
if [ "${GITHUB_REF_TYPE:-}" = tag ]; then
    tag=${GITHUB_REF_NAME#v}
    case $tag in
        *.*.*) ;;
        *) tag=$tag.0 ;;
    esac
    if [ "$tag" != "$version" ]; then
        echo "The tag $GITHUB_REF_NAME doesn't match version $version in Cargo.toml" >&2
        exit 1
    fi
fi
echo "version=$version"
