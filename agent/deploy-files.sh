#!/usr/bin/env bash
# Install the agent on the TV from a directory holding these files. Run there as a sudoer.
set -euo pipefail
cd "$(dirname "$0")"
home=/var/lib/tivi
for file in tivi-tv-mcp tivi-screen-mcp tivi-voice; do
  sudo -n install -Dm755 "$file" "/usr/local/lib/tivi-agent/$file"
done
sudo -n -u tivi mkdir -p $home/.config/opencode $home/.config/systemd/user $home/agent
sudo -n install -o tivi -g tivi -m600 opencode.jsonc $home/.config/opencode/opencode.jsonc
sudo -n install -o tivi -g tivi -m644 tivi-overlay.service computer-use.service $home/.config/systemd/user/
# The agent edits this itself, so never replace it.
sudo -n -u tivi mkdir -p $home/agent/.opencode/skills
sudo -n -u tivi test -e $home/agent/AGENTS.md || printf '# What this person has asked for\n' | sudo -n -u tivi tee $home/agent/AGENTS.md >/dev/null
