"""Check the five-minute disconnect reason: python tools/tests/ssh_idle_timeout.py [-F config] board"""

import subprocess
import sys


def main():
    if not sys.argv[1:]:
        sys.exit(__doc__)

    # Request a fresh shell and leave it idle without OpenSSH keepalive messages.
    result = subprocess.run(
        ["ssh", "-nT", "-oBatchMode=yes", "-oControlPath=none",
         "-oServerAliveInterval=0", *sys.argv[1:]],
        stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True, timeout=340,
    )
    # Both a reset and a server disconnect can return 255. Check the SSH reason.
    if "11: Session idle timeout (300s)" not in result.stderr:
        sys.exit(f"Missing SSH idle disconnect reason. OpenSSH reported:\n{result.stderr}")


if __name__ == "__main__":
    main()
