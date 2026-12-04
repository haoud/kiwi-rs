#!/bin/bash
set -e

# Check if the script is run from the root of the project by looking for files
# that should only be present in the root of the project. This script must be run
# from the root of the project because it relies on relative paths to download
# and build the toolchain in the right directories.
if [ ! -e ./README.md ]; then
	echo "This script must be run from the root of the project" 1>&2;
	echo 'Try ./scripts/build_limine.sh from the root of the project' 1>&2;
	exit 1;
fi

# Creating required directories if they don't already exist.
mkdir -p bin
mkdir -p bin/src

# Downloading and extracting limine. A directory left by a previous run (e.g. an
# interrupted build) is reused rather than deleted: remove it by hand to
# download Limine again.
cd bin/src
if [ -d limine ]; then
	echo "Limine is already downloaded in bin/src/limine"
else
	echo "Downloading limine..."
	git clone https://github.com/limine-bootloader/limine.git \
	    --branch=v10.x-binary \
	    --depth=1
fi

# Build limine
echo "Building limine..."
make -C limine
