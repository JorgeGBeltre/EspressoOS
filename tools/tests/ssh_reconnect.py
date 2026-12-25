"""Run against an idle board with key-based login: python tools/tests/ssh_reconnect.py [-F config] board"""

import subprocess
import sys


def main():
    if not sys.argv[1:]:
        sys.exit(__doc__)

    # Use a fresh TCP connection each time. Allow a few retries for FIN teardown.
    for attempt in range(1, 6):
        result = subprocess.run(
            ["ssh", "-n", "-oBatchMode=yes", "-oControlPath=none",
             "-oConnectionAttempts=5", *sys.argv[1:], "uname -s"],
            stdout=subprocess.PIPE, text=True, timeout=20,
        )
        # Older servers omit exit-status even when the command ran successfully.
        if "EspressoOS" not in result.stdout.splitlines():
            sys.exit(f"SSH session {attempt} failed to return the kernel name (rc={result.returncode})")


if __name__ == "__main__":
    main()
