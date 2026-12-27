#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR"

if [ ! -f .env ]; then
  echo "Erreur: fichier .env introuvable (copier .env.example vers .env)" >&2
  exit 1
fi
set -a
source .env
set +a

TARGET="x86_64-unknown-linux-musl"
BIN_PATH="target/${TARGET}/release/agario-rust"

echo "==> 1. Tests & compilation statique (${TARGET})"
cargo test
cargo build --release --target "${TARGET}"

echo "==> 2. Push vers GitHub"
AUTH=$(printf "x-access-token:%s" "$GITHUB_TOKEN" | base64 -w0)
git -c http.extraheader="AUTHORIZATION: basic $AUTH" push origin main

echo "==> 3. Synchronisation & deploiement sur ${SERVER_USER}@${SERVER_HOST}"
python3 - <<'PY'
import os, pty, select, subprocess, sys

host = os.environ["SERVER_HOST"]
user = os.environ["SERVER_USER"]
pw = os.environ["SERVER_PASS"]
bin_path = "target/x86_64-unknown-linux-musl/release/agario-rust"

def run_pty(argv):
    pid, fd = pty.fork()
    if pid == 0:
        os.execvp(argv[0], argv)
    out = b""
    sent = False
    while True:
        r, _, _ = select.select([fd], [], [], 30)
        if not r:
            break
        try:
            chunk = os.read(fd, 4096)
        except OSError:
            break
        if not chunk:
            break
        out += chunk
        if not sent and b"password:" in out.lower():
            os.write(fd, (pw + "\n").encode())
            sent = True
    _, status = os.waitpid(pid, 0)
    code = os.waitstatus_to_exitcode(status)
    text = out.decode("utf-8", errors="replace")
    if code != 0:
        print(text, file=sys.stderr)
        sys.exit(code)
    return text

print(run_pty([
    "ssh", "-o", "StrictHostKeyChecking=no", f"{user}@{host}",
    "cd /srv/agario-rust && git pull origin main && mkdir -p /srv/agario-rust/bin"
]))
run_pty([
    "scp", "-o", "StrictHostKeyChecking=no", bin_path,
    f"{user}@{host}:/srv/agario-rust/bin/agario-rust.new"
])
print(run_pty([
    "ssh", "-o", "StrictHostKeyChecking=no", f"{user}@{host}",
    f"mv /srv/agario-rust/bin/agario-rust.new /srv/agario-rust/bin/agario-rust && chmod +x /srv/agario-rust/bin/agario-rust && echo {pw} | sudo -S cp /srv/agario-rust/deploy/agario.service /etc/systemd/system/agario.service && echo {pw} | sudo -S systemctl daemon-reload && echo {pw} | sudo -S systemctl restart agario.service && systemctl is-active agario.service"
]))
PY
echo "==> Deploiement termine : http://${SERVER_MDNS:-agarob.local}"
