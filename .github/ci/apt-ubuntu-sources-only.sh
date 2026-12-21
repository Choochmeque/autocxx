#!/usr/bin/env bash
# Copyright 2026 Vladimir Pankratov
#
# Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
# https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
# <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
# option. This file may not be copied, modified, or distributed
# except according to those terms.

# Leaves apt with Ubuntu's own archive only: removes every source the runner
# image adds next to ubuntu.sources (packages.microsoft.com among them). CI
# installs nothing from them, and one of them being down fails `apt-get
# update`. Run it before the step adds its own sources.

set -euo pipefail

sudo find /etc/apt/sources.list.d -mindepth 1 -maxdepth 1 ! -name ubuntu.sources -print -delete
