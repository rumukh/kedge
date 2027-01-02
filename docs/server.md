# Sepulkit on a server

Agents run on a computer without a screen, and you work with them from your PC or laptop as if they were there. This is for Linux with systemd. Your PC needs Sepulkit as well, see the [README](../README.md#building).

Do all of this as the user whose projects the agents should work on, not as root. The agents can do everything that this user can do.

## Install it

```sh
curl -fsSLO https://github.com/rumukh/sepulkit/releases/latest/download/sepulkit-linux-x86_64.tar.gz
tar -xzf sepulkit-linux-x86_64.tar.gz
./sepulkit-linux-x86_64/sepulkit install
rm -r sepulkit-linux-x86_64 sepulkit-linux-x86_64.tar.gz
```

Sepulkit is now in `~/.local/share/sepulkit`, and `sepulkit` in `~/.local/bin`. Log in again if `sepulkit --version` isn't found: many systems only look into that folder if it exists at the login.

This works on x86-64 with glibc 2.28 or later. Debian 10, Ubuntu 20.04 and Red Hat Enterprise Linux 8 have that, and everything after them. For other systems, build it:

### From the code

This needs about 5 GB of disk space and 3 GB of memory, and takes a quarter of an hour with four cores. On Debian and Ubuntu:

```sh
sudo apt update && sudo apt install -y build-essential curl git
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
. ~/.cargo/env

git clone https://github.com/rumukh/sepulkit ~/sepulkit
cd ~/sepulkit
cargo run --profile handover --locked -p sepulkit-cli -- handover
mkdir -p ~/.local/bin
ln -sf ~/.local/share/sepulkit/bin/sepulkit ~/.local/bin/sepulkit
```

This builds everything and makes the first version of Sepulkit from it, in the same places as above.

## Set it up

1. **Start it with the computer:**

   ```sh
   sepulkit service install
   ```

   This makes a service of your user, so you don't have to be root. It should also run while you aren't logged in. Many systems only allow that with `sudo`, and then `sepulkit` says which command does it.

2. **Sign in to GitHub Copilot.** The first time, the host downloads GitHub's Copilot runtime, about 160 MB.

   ```sh
   sepulkit sign-in
   ```

   Open the address on any device and enter the code. If the server has no keyring, `sepulkit` asks whether it may save the token as plain text, in a file that only you can read. If you use the Copilot CLI or the GitHub CLI there, you don't need this.

   Or use models of Anthropic or OpenRouter, with a key that you've made there. Then the server doesn't need Copilot at all:

   ```sh
   sepulkit source add anthropic
   ```

   Once your PC is in, you can also do that there, in the settings of the desktop app.

3. **Let your PC in:**

   ```sh
   sepulkit pair
   ```

   This shows a command with an address, and a code. Within ten minutes, enter the address and the code in the desktop app on your PC, under "Other devices" (Ctrl+Shift+D). Or run the command there, and it asks for the code. From then on, the two know each other. With `sepulkit pair --view-only`, the other device can only watch.

If the server has a firewall, it has to let your devices reach TCP port 7373. For example with `ufw`, for a home network:

```sh
sudo ufw allow from 192.168.0.0/16 to any port 7373 proto tcp
```

With [Tailscale](https://tailscale.com) on both, your PC also finds the server when it's somewhere else. There's nothing to set for that. Never open the port to the internet: Sepulkit doesn't answer addresses from there anyway.

4. **Say what it may do by itself.** While you're away, Sepulkit can keep long conversations in the model's cache. That costs a few credits, and saves many more when you come back. On a new server, it only does that after a yes: it asks before your first session there, or you say it now.

   ```sh
   sepulkit settings                  # what there is, and what it costs
   sepulkit settings keep-cache on
   ```

## Use it

In the desktop app, the sessions of the server are in the list, with its name next to them. Ctrl+K also finds what was said there, and Ctrl+Shift+N starts a new one there. In a terminal on the PC, with the name that `sepulkit pair` has shown:

```sh
sepulkit --on server                                        # talk to the agent of the latest session
sepulkit --on server new --folder ~/project "Fix the tests"
sepulkit --on server list
sepulkit find --everywhere "rate limit"                     # what was said, here and on all other devices
sepulkit --on server trust ~/project
sepulkit devices                                            # who's paired, and who's there
```

Paths start in your home folder on the server. The agents go on when you close the lid, and whatever you've sent before the connection broke runs once.

A server doesn't sleep, so it's a good place for what should start by itself. Tell an agent there, such as "Look at the new issues every weekday at 9". It means your 9:00, also if the server goes by another clock. `sepulkit --on server automation` shows what's set up, and what has come of it. In the desktop app, that's on the same page as what you have on your PC (Ctrl+Shift+R).

## A lost device

1. **Lock it out** with `sepulkit devices revoke NAME` on the server, or from another paired device: in the desktop app under "Other devices", or with `sepulkit --on server devices revoke NAME`. That counts at once, and codes from `sepulkit pair` that nobody has used yet aren't good any more. Whatever the device had going on the server ends, too: its waiting prompts, the turn that the agent is working on for it, commands that it has approved, a sign-in, and automations that it has set up. Sepulkit says what that was. If some of it was yours, send it again.
2. **See who else is in.** `sepulkit` then lists all devices that still get in, and since when. Lock out those that aren't yours.

That's all if the device could only watch, or if nobody else can have used it, for example because it was locked and its disk is encrypted.

**Otherwise, somebody has had full control.** They could do everything on the server that your user can do, and a lockout doesn't undo that. They may have read files, left programs behind, or copied the key with which the server proves who it is. So treat it like any computer that somebody has broken into, and change the passwords and keys that were on it. What they've written in a session stays in its conversation, and the agent takes it for your words, so rather start new ones. For a new key of Sepulkit:

1. On the server: `rm ~/.local/share/sepulkit/device-key && sepulkit stop-host`. Then the host starts again and makes one.
2. On each device that works with the server: `sepulkit devices forget server`, and then pair it again.
3. On each device that the server itself can work with: `sepulkit devices revoke server`, and then pair it again. The old key would still open them.

## When something is wrong

| | |
|---|---|
| `sepulkit service` | Whether the service runs, and whether it starts with the computer |
| `sepulkit versions` | Which version of Sepulkit runs, and which others there are |
| `sepulkit versions back` | Goes back to the last version, even if the new one doesn't start |
| `journalctl --user -u sepulkit-host.service` | What systemd says about it |
| `~/.local/share/sepulkit/logs/host.log` | What the host does |
| `~/.local/share/sepulkit/logs/supervisor.log` | How Sepulkit changes to other versions, and why it goes back |
| `sepulkit devices` on the PC | Why a device can't be reached |
| `sepulkit stop-host` on the server | Starts the host again, for example after you've changed `.profile` or `settings.json` |

## Update it

```sh
sepulkit update                                   # to the latest release
cd ~/sepulkit && git pull && sepulkit handover       # or from the code
```

Sepulkit tries the new version, and then changes to it. The agents go on in it, and so do their commands, such as a server or a long build. If something is wrong with the new version, the last one comes back by itself.

**From your PC,** it's `sepulkit --on server update`, or the button next to the server under "Other devices" in the desktop app. The server gets the release itself, and the rest is the same. A server with Sepulkit 0.3.0 or older can't do that yet, so run `sepulkit update` there once.

## Remove it

1. On the PC: `sepulkit devices forget server`.
2. On the server: `sepulkit uninstall --with-data`. This ends all agents and deletes everything: all versions, sessions, what's in the folders of chats, keys and settings, the service and Sepulkit's own sign-in. Without `--with-data`, everything stays that you'd miss if you installed Sepulkit again. If you've built it yourself, delete `~/sepulkit`, too.

3. If nothing else of your user should run while you aren't logged in: `sudo loginctl disable-linger $USER`.
4. If you've let it through the firewall: `sudo ufw delete allow from 192.168.0.0/16 to any port 7373 proto tcp`.
5. If you've signed in with `sepulkit sign-in`: GitHub accepts the token until you revoke it in [your settings](https://github.com/settings/applications), under "GitHub Copilot CLI". The same goes for a key of Anthropic or OpenRouter: it works until you delete it there.
6. If you only needed Rust for this: `rustup self uninstall`.
