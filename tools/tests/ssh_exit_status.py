"""Check OpenSSH exit codes with key-based login: python tools/tests/ssh_exit_status.py [-F config] board"""

import subprocess
import sys


def main():
    if not sys.argv[1:]:
        sys.exit(__doc__)

    for command, expected in [("true", 0), ("false", 1), ("exit 7", 7)]:
        result = subprocess.run(
            ["ssh", "-n", "-oBatchMode=yes", "-oControlPath=none",
             "-oConnectionAttempts=5", *sys.argv[1:], command],
            timeout=20,
        )
        if result.returncode != expected:
            sys.exit(f"{command!r}: expected exit status {expected}, got {result.returncode}")


if __name__ == "__main__":
    main()
