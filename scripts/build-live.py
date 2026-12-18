"""Build the release binary with the public OAuth defaults from yazio-mcp."""

import hashlib
import os
import re
import subprocess
import sys
import urllib.request

REVISION = "aa22a513abaa7e6ebbac8c424b0143c296b14e79"
SOURCE = f"https://raw.githubusercontent.com/fliptheweb/yazio-mcp/{REVISION}/src/api/http.ts"
SHA256 = "192fd5a1d861ee3fbf99074eca4ae6b7f5795523def888210682c686c4188b67"


def defaults(source):
    # Treat upstream as data only. Review both pins together before updating.
    if hashlib.sha256(source).hexdigest() != SHA256:
        raise SystemExit("Unexpected yazio-mcp source checksum")
    values = {}
    for key in ("DEFAULT_CLIENT_ID", "DEFAULT_CLIENT_SECRET"):
        match = re.search(rf"^export const {key} = '([^'\r\n]+)';", source.decode(), re.M)
        if not match:
            raise SystemExit(f"Missing {key} in pinned source")
        values[f"BUTLER_{key}"] = match[1]
    return values


def main(args):
    with urllib.request.urlopen(SOURCE, timeout=30) as response:
        client = defaults(response.read(256 * 1024))
    # Pass values by environment only, so they stay out of arguments and logs.
    return subprocess.run(
        ["cargo", "build", "--release", "--locked", "--package", "yazio-butler", *args],
        env={**os.environ, **client},
    ).returncode


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
