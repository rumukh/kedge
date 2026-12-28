# Kedge on a server

Agents run on a computer without a screen, and you work with them from your PC or laptop as if they were there. This is for Linux with systemd. Your PC needs Kedge as well, see the [README](../README.md#building).

Do all of this as the user whose projects the agents should work on, not as root. The agents can do everything that this user can do.

## Install it

```sh
curl -fsSLO https://github.com/rumukh/kedge/releases/latest/download/kedge-linux-x86_64.tar.gz
tar -xzf kedge-linux-x86_64.tar.gz
./kedge-linux-x86_64/kedge install
rm -r kedge-linux-x86_64 kedge-linux-x86_64.tar.gz
```

Kedge is now in `~/.local/share/kedge`, and `kedge` in `~/.local/bin`. Log in again if `kedge --version` isn't found: many systems only look into that folder if it exists at the login.

This works on x86-64 with glibc 2.28 or later. Debian 10, Ubuntu 20.04 and Red Hat Enterprise Linux 8 have that, and everything after them. For other systems, build it:

### From the code

This needs about 5 GB of disk space and 3 GB of memory, and takes a quarter of an hour with four cores. On Debian and Ubuntu:

```sh
sudo apt update && sudo apt install -y build-essential curl git
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
. ~/.cargo/env

git clone https://github.com/rumukh/kedge ~/kedge
cd ~/kedge
cargo run --profile handover --locked -p kedge-cli -- handover
mkdir -p ~/.local/bin
ln -sf ~/.local/share/kedge/bin/kedge ~/.local/bin/kedge
```

This builds everything and makes the first version of Kedge from it, in the same places as above.

## Set it up

1. **Start it with the computer:**

   ```sh
   kedge service install
   ```

   This makes a service of your user, so you don't have to be root. It should also run while you aren't logged in. Many systems only allow that with `sudo`, and then `kedge` says which command does it.

2. **Sign in to GitHub Copilot.** The first time, the host downloads GitHub's Copilot runtime, about 160 MB.

   ```sh
   kedge sign-in
   ```

   Open the address on any device and enter the code. If the server has no keyring, `kedge` asks whether it may save the token as plain text, in a file that only you can read. If you use the Copilot CLI or the GitHub CLI there, you don't need this.

3. **Let your PC in:**

   ```sh
   kedge pair
   ```

   This shows a command with an address, and a code. Within ten minutes, enter the address and the code in the desktop app on your PC, under "Other devices" (Ctrl+Shift+D). Or run the command there, and it asks for the code. From then on, the two know each other. With `kedge pair --view-only`, the other device can only watch.

If the server has a firewall, it has to let your devices reach TCP port 7373. For example with `ufw`, for a home network:

```sh
sudo ufw allow from 192.168.0.0/16 to any port 7373 proto tcp
```

With [Tailscale](https://tailscale.com) on both, your PC also finds the server when it's somewhere else. There's nothing to set for that. Never open the port to the internet: Kedge doesn't answer addresses from there anyway.

## Use it

In the desktop app, the sessions of the server are in the list, with its name next to them. Ctrl+Shift+N starts a new one there. In a terminal on the PC, with the name that `kedge pair` has shown:

```sh
kedge --on server                                        # talk to the agent of the latest session
kedge --on server new --folder ~/project "Fix the tests"
kedge --on server list
kedge --on server trust ~/project
kedge devices                                            # who's paired, and who's there
```

Paths start in your home folder on the server. The agents go on when you close the lid, and whatever you've sent before the connection broke runs once.

## A lost device

1. **Lock it out** with `kedge devices revoke NAME` on the server, or from another paired device: in the desktop app under "Other devices", or with `kedge --on server devices revoke NAME`. That counts at once, and codes from `kedge pair` that nobody has used yet aren't good any more. Whatever the device had going on the server ends, too: its waiting prompts, the turn that the agent is working on for it, commands that it has approved, and a sign-in. Kedge says what that was. If some of it was yours, send it again.
2. **See who else is in.** `kedge` then lists all devices that still get in, and since when. Lock out those that aren't yours.

That's all if the device could only watch, or if nobody else can have used it, for example because it was locked and its disk is encrypted.

**Otherwise, somebody has had full control.** They could do everything on the server that your user can do, and a lockout doesn't undo that. They may have read files, left programs behind, or copied the key with which the server proves who it is. So treat it like any computer that somebody has broken into, and change the passwords and keys that were on it. What they've written in a session stays in its conversation, and the agent takes it for your words, so rather start new ones. For a new key of Kedge:

1. On the server: `rm ~/.local/share/kedge/device-key && kedge stop-host`. Then the host starts again and makes one.
2. On each device that works with the server: `kedge devices forget server`, and then pair it again.
3. On each device that the server itself can work with: `kedge devices revoke server`, and then pair it again. The old key would still open them.

## When something is wrong

| | |
|---|---|
| `kedge service` | Whether the service runs, and whether it starts with the computer |
| `kedge versions` | Which version of Kedge runs, and which others there are |
| `kedge versions back` | Goes back to the last version, even if the new one doesn't start |
| `journalctl --user -u kedge-host.service` | What systemd says about it |
| `~/.local/share/kedge/logs/host.log` | What the host does |
| `~/.local/share/kedge/logs/supervisor.log` | How Kedge changes to other versions, and why it goes back |
| `kedge devices` on the PC | Why a device can't be reached |
| `kedge stop-host` on the server | Starts the host again, for example after you've changed `.profile` or `settings.json` |

## Update it

```sh
kedge update                                   # to the latest release
cd ~/kedge && git pull && kedge handover       # or from the code
```

Kedge tries the new version, and then changes to it. Commands of agents have a minute to come to their end before that. If they need longer, Kedge asks you about them. The agents go on in the new version. If something is wrong with it, the last one comes back by itself.

**From your PC,** it's `kedge --on server update`, or the button next to the server under "Other devices" in the desktop app. The server gets the release itself, and the rest is the same. A server with Kedge 0.3.0 or older can't do that yet, so run `kedge update` there once.

## Remove it

1. On the PC: `kedge devices forget server`.
2. On the server: `kedge uninstall --with-data`. This ends all agents and deletes everything: all versions, sessions, keys and settings, the service and Kedge's own sign-in. Without `--with-data`, everything stays that you'd miss if you installed Kedge again. If you've built it yourself, delete `~/kedge`, too.

3. If nothing else of your user should run while you aren't logged in: `sudo loginctl disable-linger $USER`.
4. If you've let it through the firewall: `sudo ufw delete allow from 192.168.0.0/16 to any port 7373 proto tcp`.
5. If you've signed in with `kedge sign-in`: GitHub accepts the token until you revoke it in [your settings](https://github.com/settings/applications), under "GitHub Copilot CLI".
6. If you only needed Rust for this: `rustup self uninstall`.
