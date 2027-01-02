//! Programs that can do something that can't be undone.
//!
//! A pattern lists what has to follow the program: words in this order, and options anywhere.
//! `x*` stands for any word that starts like this, `*x` for one that ends like this, `...` for any
//! number of words, and `!x` for an option or a word that must not be there. Alternatives have `|`
//! in between. `@x` in front of the pattern stands for a script with that name.

use std::{mem, net::Ipv4Addr};

use super::{
    UNKNOWN,
    files::{Parameters, is_on_server, synced, value, values},
    programs::{find_option, is_option, takes_next},
};

struct Group {
    does: &'static str,
    /// Whether it's fine if it only concerns a server on this computer.
    is_remote: bool,
    /// Whether only a name says what it does. Then `deploy:local` or `release-dry-run` are fine.
    is_guess: bool,
    /// Names of programs, and patterns for their arguments.
    rules: &'static [(&'static str, &'static str)],
}

const PUBLISHES: &str = "publishes something, and that can't be taken back";
const DATABASE: &str = "deletes everything in the database";
const OVERWRITES: &str = "can remove commits from the server";
const COMMITS: &str = "deletes commits that nothing else leads to";
const CLOUD: &str = "changes things in the cloud without asking again";
const AGENTS: &str = "stops what all agents are doing";
/// The command that this is about is still checked.
pub const LATER: &str = "makes this computer do something by itself later, where you don't see it. With \
                         `sepulkit automation`, you would";

// What only the user should do with Sepulkit itself. `sepulkit` refuses it when an agent calls, but it only
// knows that from a variable.
const RIGHTS: &str = "lets agents do more without asking";
const ACCOUNT: &str = "changes the account that all agents use";
const SOURCES: &str =
    "changes whose models agents use, and with that who reads along and what it costs";
const SESSIONS: &str = "deletes sessions with everything in them";
const DEVICES: &str = "changes which other devices can use the agents";
const COSTS: &str = "changes what Sepulkit does by itself, and that can cost you something";

const GROUPS: &[Group] = &[
    Group {
        does: PUBLISHES,
        is_remote: true,
        is_guess: false,
        rules: &[
            ("npm pnpm bun", "publish"),
            ("yarn", "publish | ... npm publish"),
            ("lerna changeset changesets jsr deno rush", "publish"),
            ("lein", "deploy"),
            (
                "nx",
                "release publish | release !--skip-publish !version !changelog !plan !plan:check",
            ),
            ("semantic-release", "!-d"),
            ("release-it", "!--changelog !--release-version"),
            ("np", "!--preview"),
            ("goreleaser", "release !--snapshot !--skip=publish"),
            ("release-plz", "release"),
            (
                "cargo",
                "publish | release --execute | release -x | workspaces publish | ws publish",
            ),
            ("poetry uv flit hatch pdm maturin", "publish | upload"),
            ("twine", "upload"),
            ("setup.py", "... upload"),
            ("gem", "push"),
            ("rake", "release"),
            ("dotnet", "nuget push"),
            ("nuget choco", "push"),
            (
                "docker podman nerdctl buildah",
                "push | image push | manifest push | compose push",
            ),
            (
                "docker podman nerdctl",
                "build --push | buildx build --push | buildx bake --push | compose build --push \
                 | buildx imagetools create",
            ),
            (
                "docker podman nerdctl",
                "build --output=type=registry | build -o=type=registry | build --output=push=true \
                 | build -o=push=true",
            ),
            (
                "docker podman nerdctl",
                "buildx build --output=type=registry | buildx build -o=type=registry \
                 | buildx build --output=push=true | buildx build -o=push=true",
            ),
            ("skopeo", "copy * docker://*"),
            ("docker-compose podman-compose", "push"),
            (
                "crane gcrane regctl oras helm apptainer singularity",
                "push",
            ),
            ("crane gcrane oras", "copy | cp"),
            ("regctl", "image copy"),
            ("cosign", "sign !--tlog-upload=false"),
            (
                "mvn mvnw",
                "... deploy | ... deploy:* | ... site-deploy | ... site:deploy | ... release:perform \
                 | ... nexus-staging:release",
            ),
            (
                "gradle gradlew",
                "... publish | ... *:publish | ... publishAll* | ... *:publishAll*",
            ),
            (
                "gradle gradlew",
                "... publishPlugin* | ... publishToSonatype | ... publish*MavenCentral* \
                 | ... *publish*Bundle | ... *publish*Apk | ... *promoteArtifact",
            ),
            (
                "sbt",
                "... publish | ... publishSigned | ... +publish* | ... sona*Release | ... ci-release",
            ),
            ("xcrun altool", "--upload-app | --upload-package"),
            ("vsce ovsx", "publish"),
            ("pod", "trunk push"),
            ("dart flutter", "pub publish"),
            ("mix", "hex.publish"),
            ("expo opam vhs", "publish"),
            ("rebar3", "hex publish"),
            ("pio platformio", "pkg publish"),
            ("pulumi", "package publish | policy publish"),
            ("cpan-upload", "!-h"),
            (
                "stack cabal luarocks conan anaconda conda ia asciinema",
                "upload",
            ),
            ("hf huggingface-cli", "upload"),
            ("snapcraft", "upload | release | push"),
            ("wingetcreate", "submit"),
            (
                "gh",
                "release create !--draft !-d | release edit --draft=false",
            ),
            ("gh", "gist create --public | gist create -p"),
            ("gh", "repo create --public | repo edit --visibility=public"),
            ("glab", "release create"),
            ("publish-module publish-script publish-psresource", ""),
        ],
    },
    Group {
        does: "sounds like it publishes something",
        is_remote: true,
        is_guess: true,
        rules: &[
            (
                "npm pnpm yarn bun",
                "run publish* | run release | run release:*",
            ),
            ("pnpm yarn bun", "publish:* | release | release:*"),
            ("make just task rake grunt gulp ant mage", "... publish*"),
            ("deno", "task publish* | task release"),
            (
                "composer",
                "release | run release | run-script release | run publish* | run-script publish*",
            ),
            ("mise", "run publish* | run release"),
            ("turbo nx lerna", "run ... publish* | run ... release*"),
            ("gh", "workflow run publish* | workflow run release*"),
            (
                "fastlane",
                "... release | ... deliver | ... supply | ... beta | ... deploy | ... upload*",
            ),
            // Not `publish-assets.mjs`: such scripts often only copy something to another folder.
            ("@publish @release", ""),
        ],
    },
    Group {
        does: "replaces files of a release that others may already have",
        is_remote: true,
        is_guess: false,
        rules: &[("gh", "release upload --clobber")],
    },
    Group {
        does: "puts something online",
        is_remote: true,
        is_guess: false,
        rules: &[
            ("vercel now", "... --prod !build"),
            ("netlify", "deploy --prod | deploy -p"),
            (
                "firebase wrangler fly flyctl eb serverless sls sam cdk azd",
                "deploy | publish",
            ),
            ("wrangler", "pages deploy | versions deploy"),
            ("supabase", "functions deploy | db push !--local"),
            ("git", "push heroku | push dokku"),
            ("kamal", "deploy | redeploy | setup"),
            ("cap", "... deploy | ... deploy:*"),
            ("cdktf swa caprover chalice zappa", "deploy"),
            ("docusaurus ng hugo middleman", "deploy"),
            (
                "hexo",
                "deploy | d | g -d | generate -d | generate --deploy",
            ),
            ("quarto", "publish"),
            ("doctl", "apps create-deployment | serverless deploy"),
            ("heroku", "container:release | rollback | releases:rollback"),
            ("render", "deploys create"),
            (
                "sf sfdx",
                "project deploy start | force:source:deploy | force:source:push",
            ),
            ("cf", "push"),
            (
                "copilot",
                "deploy | svc deploy | env deploy | job deploy | app deploy",
            ),
            ("func", "azure functionapp publish"),
            ("azd railway", "up"),
            ("sst", "deploy"),
            ("eas", "update | submit"),
            (
                "gcloud",
                "... app deploy | ... run deploy | ... functions deploy",
            ),
            (
                "aws",
                "cloudformation deploy | lambda update-function-code | ecs update-service",
            ),
            ("mkdocs", "gh-deploy"),
            ("mike", "deploy --push"),
            ("amplify", "push | publish"),
            (
                "az",
                "webapp up | webapp deploy | functionapp deploy | * deployment source config-zip",
            ),
            ("publish-azwebapp", ""),
            ("clasp", "push | deploy"),
            ("gh-pages", ""),
            ("surge", "!list !login !logout !whoami !token !teardown"),
        ],
    },
    Group {
        does: "sounds like it puts something online",
        is_remote: true,
        is_guess: true,
        rules: &[
            ("npm pnpm yarn bun", "run deploy*"),
            ("pnpm yarn bun", "deploy:*"),
            (
                "make just task rake fab invoke grunt gulp ant mage",
                "... deploy*",
            ),
            ("deno", "task deploy* | deploy"),
            (
                "composer",
                "deploy | deploy:* | run deploy* | run-script deploy*",
            ),
            ("mise", "run deploy*"),
            (
                "turbo nx lerna moon",
                "run ... deploy* | run ... *:deploy | deploy",
            ),
            ("gh", "workflow run deploy*"),
            ("@deploy*", ""),
        ],
    },
    Group {
        does: CLOUD,
        is_remote: true,
        is_guess: false,
        rules: &[
            (
                "terraform tofu terragrunt",
                "... apply -auto-approve | ... apply --auto-approve",
            ),
            // With a plan it doesn't ask either.
            ("terraform tofu terragrunt", "... apply *"),
            ("terragrunt", "run-all apply | run --all apply"),
            ("pulumi", "up --yes | up -y"),
        ],
    },
    Group {
        does: "changes other computers",
        is_remote: true,
        is_guess: false,
        rules: &[(
            "ansible-playbook",
            "* !--check !-C !--syntax-check !--list-hosts !--list-tasks !--list-tags \
             !--connection=local",
        )],
    },
    Group {
        does: OVERWRITES,
        is_remote: true,
        is_guess: false,
        rules: &[("gh", "repo sync --force")],
    },
    Group {
        does: "deletes backups",
        is_remote: true,
        is_guess: false,
        rules: &[
            ("restic", "... forget !-n | ... prune !-n"),
            ("velero", "backup delete"),
            ("tarsnap", "-d"),
            ("snapper", "delete"),
            ("timeshift", "--delete | --delete-all"),
            ("borg borgmatic", "... delete !-n | ... prune !-n"),
            (
                "duplicity",
                "remove-older-than --force | remove-all-but-n-full --force",
            ),
        ],
    },
    Group {
        does: "deletes something on a server",
        is_remote: true,
        is_guess: false,
        rules: &[
            (
                "gh",
                "repo delete | release delete | issue delete | gist delete | run delete",
            ),
            (
                "gh",
                "project delete | codespace delete | label delete | ruleset delete",
            ),
            (
                "gh",
                "variable delete | secret delete | release delete-asset | variable remove \
                 | secret remove | ssh-key delete | gpg-key delete | repo deploy-key delete",
            ),
            (
                "glab",
                "repo delete | project delete | release delete | issue delete | mr delete",
            ),
            (
                "glab",
                "variable delete | ssh-key delete | deploy-key delete | schedule delete \
                 | label delete | snippet delete",
            ),
            ("hub", "delete"),
            ("npm pnpm vsce ovsx", "unpublish"),
            ("yarn", "npm unpublish"),
            ("npm", "team destroy | token revoke | token delete"),
            ("cargo gem", "yank !--undo"),
            ("pod", "trunk delete"),
            (
                "pio platformio",
                "pkg unpublish !--undo | account destroy | org destroy | team destroy",
            ),
            ("dotnet", "nuget delete"),
            (
                "nuget skopeo crane gcrane apptainer singularity ia",
                "delete",
            ),
            ("regctl kaggle doppler", "... delete"),
            ("surge", "teardown"),
            ("hf huggingface-cli", "repo delete | repo-files delete"),
            (
                "az gcloud ibmcloud oci doctl hcloud scw linode-cli openstack exo",
                "... delete | ... purge",
            ),
            ("az", "... delete-*"),
            ("doctl hcloud scw", "... destroy"),
            ("aws", "s3 rb | s3 rm"),
            (
                "aws",
                "* delete-* | * terminate-* | * purge-* | * deregister-* | * destroy-*",
            ),
            (
                "aws",
                "* batch-delete-* | * admin-delete-* | kms schedule-key-deletion \
                 | acm-pca revoke-certificate",
            ),
            (
                "az",
                "deployment * create --mode=Complete | deployment * create --mode=complete",
            ),
            ("oci ibmcloud linode-cli", "... *-delete"),
            ("oci", "... terminate"),
            ("ibmcloud", "... rm | ... *-rm"),
            ("aliyun", "* Delete* | * Release*"),
            ("vultr-cli", "... delete | ... destroy"),
            ("gsutil", "rm | rb"),
            ("gcloud", "storage rm"),
            ("bq", "rm"),
            ("azcopy", "remove | rm"),
            ("rclone", "delete | purge | deletefile"),
            (
                "docker",
                "stack rm | service rm | secret rm | swarm leave --force",
            ),
            ("s3cmd mc s5cmd", "rm | rb | del"),
            ("b2", "rm | delete-* | ... delete | sync --delete"),
            ("hdfs", "dfs -rm | dfs -rmr"),
            ("hadoop", "fs -rm | fs -rmr | dfs -rm | dfs -rmr"),
            (
                "argocd",
                "... delete | app sync --prune | app rollback --prune",
            ),
            ("flux", "delete | uninstall"),
            ("helmfile", "destroy | delete"),
            ("eb", "terminate"),
            ("cf", "delete | delete-*"),
            ("bosh", "... delete-*"),
            ("juju", "destroy-* | remove-* | kill-controller"),
            ("dokku", "*:destroy"),
            (
                "vault",
                "delete | kv delete | kv destroy | kv metadata delete | secrets disable \
                 | auth disable",
            ),
            ("consul", "kv delete"),
            ("etcdctl", "... del"),
            ("nomad", "... stop -purge | ... stop --purge"),
            (
                "rabbitmqctl",
                "delete_* | purge_queue | reset | force_reset",
            ),
            ("kafka-topics kafka-topics.sh", "--delete"),
            ("ceph", "... delete | ... rm | ... purge"),
            ("rados", "rm | rmpool | purge"),
            ("rbd", "rm | remove | ... purge"),
            ("cephadm", "rm-cluster | zap-osds"),
            ("kubeadm talosctl", "reset"),
            ("azd", "down"),
            ("kubectl oc", "delete | replace --force | apply --prune"),
            ("skaffold ko", "delete"),
            ("kompose", "down"),
            ("devspace", "purge"),
            ("kamal", "remove"),
            ("helm", "uninstall | delete | del | un"),
            ("eksctl kops", "delete"),
            (
                "terraform tofu terragrunt",
                "... destroy | ... apply -destroy",
            ),
            (
                "terraform tofu",
                "workspace delete -force | state push -force",
            ),
            ("pulumi", "destroy | stack rm | down | env rm"),
            ("cdk", "destroy"),
            ("sam amplify", "delete"),
            ("serverless sls sst", "remove"),
            (
                "copilot",
                "app delete | svc delete | env delete | job delete",
            ),
            ("fly flyctl", "... destroy | ... delete"),
            // Concourse calls its program like that, too.
            ("fly", "... destroy-pipeline"),
            (
                "heroku",
                "destroy | *:destroy | *:reset | *:remove | *:delete",
            ),
            ("vercel", "remove | rm | ... rm"),
            ("netlify", "*:delete"),
            (
                "firebase",
                "*:delete | *:destroy | *:remove | hosting:disable",
            ),
            ("wrangler", "... delete"),
            ("railway", "down | ... delete"),
            ("supabase", "... delete | db reset --linked"),
            ("cloudflared", "tunnel delete"),
            ("databricks snow", "... delete | ... drop"),
            ("turso", "db destroy | group destroy"),
            ("pscale neonctl neon op bw", "... delete"),
            (
                "remove-githubrepository remove-sqldatabase remove-dba* remove-pnp* remove-spo* \
                 remove-mailbox*",
                "",
            ),
            // The names in these modules say which cloud they're for.
            (
                "remove-az* remove-mg* remove-ad* remove-s3* remove-ec2* remove-rds*",
                "",
            ),
            (
                "remove-iam* remove-cfn* remove-lm* remove-ddb* remove-eks*",
                "",
            ),
        ],
    },
    Group {
        does: DATABASE,
        is_remote: false,
        is_guess: false,
        rules: &[
            (
                "prisma",
                "migrate reset | db push --accept-data-loss | db push --force-reset",
            ),
            (
                "rails rake",
                "db:drop | db:reset | db:purge | db:migrate:reset",
            ),
            (
                "artisan",
                "migrate:fresh | migrate:reset | migrate:refresh | db:wipe",
            ),
            ("manage.py django-admin", "flush | reset_db"),
            ("sequelize sequelize-cli", "db:drop | db:migrate:undo:all"),
            ("typeorm", "schema:drop"),
            ("dotnet", "ef database drop"),
            ("mix", "ecto.drop | ecto.reset"),
            ("sqlx", "database drop | database reset"),
            ("diesel", "database reset"),
            ("flyway", "clean"),
            ("liquibase", "drop-all | dropAll"),
            ("knex", "migrate:rollback --all"),
            ("alembic", "downgrade base"),
            ("flask", "db downgrade base"),
            ("manage.py", "migrate * zero"),
            ("drizzle-kit", "push --force"),
        ],
    },
    Group {
        does: "deletes something that isn't part of the project",
        is_remote: false,
        is_guess: false,
        rules: &[
            ("wsl", "--unregister"),
            (
                "docker podman nerdctl",
                "volume rm | volume prune | system prune --volumes",
            ),
            (
                "docker podman nerdctl",
                "compose down -v | compose down --volumes",
            ),
            ("docker-compose podman-compose", "down -v | down --volumes"),
            (
                "mkfs* newfs* mke2fs mkswap wipefs sfdisk sgdisk diskpart blkdiscard nwipe",
                "",
            ),
            (
                "fdisk gdisk cgdisk cfdisk",
                "!-l !-x !--list !--list-details",
            ),
            (
                "parted",
                "... mklabel | ... mktable | ... mkpart | ... rm | ... resizepart | ... rescue \
                 | ... set | ... name | ... toggle | !-l !--list !print !align-check",
            ),
            ("lvremove lvreduce vgremove pvremove pvcreate", ""),
            ("sg_format sg_sanitize", ""),
            ("bcachefs", "format"),
            ("badblocks", "-w"),
            ("systemd-sysinstall", "--erase"),
            ("woeusb", "-d | --device"),
            ("ventoy", "-i | -I"),
            ("asr", "restore --erase"),
            ("ndctl", "destroy-namespace"),
            ("efibootmgr", "-B | --delete-bootnum"),
            ("systemd-tmpfiles", "--purge"),
            (
                "fastboot",
                "erase | format | -w | flashing unlock | oem unlock",
            ),
            ("stratis", "... destroy"),
            ("zfs zpool", "destroy"),
            ("zfs", "rollback"),
            ("zpool", "labelclear | create -f"),
            ("mdadm", "--zero-superblock | --create | -C"),
            ("hdparm", "--security-erase | --security-erase-enhanced"),
            (
                "limactl lxc incus tart prlctl orb orbctl devpod ddev",
                "delete",
            ),
            ("limactl", "remove | rm"),
            ("lxc-destroy", ""),
            ("lando", "destroy"),
            ("distrobox toolbox", "rm"),
            (
                "vboxmanage",
                "unregistervm --delete | unregistervm --delete-all | closemedium --delete \
                 | snapshot * delete",
            ),
            ("qm pct", "destroy | delsnapshot | rollback"),
            ("qm", "disk unlink | unlink"),
            ("pvesm", "free"),
            ("atrm", ""),
            ("at", "-r | -d"),
            ("apt apt-get", "purge | remove --purge | autoremove --purge"),
            ("dpkg", "-P | --purge"),
            ("brew", "uninstall --zap | remove --zap"),
            ("snap winget scoop", "uninstall --purge | remove --purge"),
            ("scoop", "uninstall -p"),
            ("flatpak", "uninstall --delete-data"),
            ("iptables ip6tables", "-F | -X"),
            ("nft", "flush"),
            ("ufw", "... reset"),
            ("netsh", "... reset | ... delete"),
            (
                "journalctl",
                "--vacuum-time | --vacuum-size | --vacuum-files",
            ),
            ("defaults", "delete"),
            ("trash-empty trash-rm", ""),
            ("trash", "empty"),
            ("gio", "trash --empty"),
            ("vaultcmd", "/deletecreds:*"),
            ("btrfs", "subvolume delete"),
            ("cryptsetup", "luksFormat | luksErase | erase"),
            ("nvme", "format | sanitize | delete-ns | write-zeroes"),
            (
                "diskutil",
                "erase* | zeroDisk | secureErase | partitionDisk | apfs delete* | apfs erase*",
            ),
            ("tmutil", "delete* | disable*"),
            (
                "gpg gpg2",
                "--delete-keys | --delete-secret-keys | --delete-secret-and-public-key",
            ),
            ("pass", "rm | remove | delete"),
            ("security", "delete-*"),
            ("podman", "system reset | machine rm | machine reset"),
            // There's no copy of what such a key has.
            ("ykman", "... reset"),
            ("fido2-token", "-R | -D"),
            ("gpg-card", "factory-reset"),
            ("secret-tool", "clear"),
            ("colima", "delete"),
            ("multipass", "delete --purge | purge"),
            ("vagrant", "destroy | snapshot delete"),
            (
                "virsh",
                "undefine | vol-delete | pool-delete | snapshot-delete",
            ),
            ("bcdedit", "/delete"),
            ("pnputil", "/delete-driver"),
            ("certutil", "-delstore | /delstore | -delkey | /delkey"),
            (
                "manage-bde",
                "-delete | /delete | -forcerecovery | /forcerecovery",
            ),
            ("systemreset", ""),
            ("fsutil", "file setzerodata | usn deletejournal"),
            ("dscl", "-delete"),
            ("sysadminctl", "-deleteUser"),
            ("nvram", "-c | -d"),
            ("bleachbit bleachbit_console", "-c | --clean | -s | --shred"),
            ("cmdkey", "/delete:* | /delete"),
            ("wevtutil", "cl | clear-log"),
            ("wmic", "... delete"),
            (
                "remove-virtualdisk remove-storagepool remove-vmsnapshot remove-vhd clear-eventlog",
                "",
            ),
            ("remove-ciminstance remove-wmiobject remove-appxpackage", ""),
            (
                "reset-appxpackage remove-appxprovisionedpackage clear-tpm remove-bitlockerkeyprotector \
                 remove-bcdelement remove-bcdentry",
                "",
            ),
            (
                "restore-computer disable-computerrestore remove-eventlog remove-smbshare \
                 remove-physicaldisk clear-storagebusdisk remove-pmemdisk initialize-pmemphysicaldevice",
                "",
            ),
            (
                "clear-itemproperty remove-localgroup remove-netfirewallrule reset-physicaldisk \
                 restore-vmsnapshot",
                "",
            ),
            (
                "format-volume clear-disk initialize-disk remove-partition clear-recyclebin",
                "",
            ),
            ("vssadmin wbadmin", "delete"),
            ("reg", "delete"),
            ("remove-itemproperty remove-vm", ""),
            ("crontab", "-r"),
            ("userdel deluser groupdel remove-localuser", ""),
            ("schtasks", "/delete"),
            ("net", "user /delete | localgroup /delete | share /delete"),
            ("sc", "delete"),
            ("unregister-scheduledtask remove-service", ""),
        ],
    },
    Group {
        does: COMMITS,
        is_remote: false,
        is_guess: false,
        rules: &[
            ("git", "reflog expire | reflog delete | filter-repo | prune"),
            ("git", "gc --prune=now | gc --prune=all"),
        ],
    },
    // Whoever agrees to a command doesn't always see that it isn't only for now. For that, there's
    // `sepulkit automation`, which asks before anything repeats, and shows what's there and what it costs.
    Group {
        does: LATER,
        is_remote: false,
        is_guess: false,
        rules: &[
            ("schtasks", "/create | /change"),
            (
                "register-scheduledtask register-scheduledjob set-scheduledtask set-scheduledjob \
                 enable-scheduledtask enable-scheduledjob",
                "",
            ),
            ("at batch", "!-l !-r !-d !-c !-V"),
            (
                "systemctl",
                "enable *.timer | start *.timer | reenable *.timer",
            ),
            (
                "systemd-run",
                "--on-calendar | --on-active | --on-boot | --on-startup | --on-unit-active \
                 | --on-unit-inactive",
            ),
            ("launchctl", "load | bootstrap | submit"),
        ],
    },
    Group {
        does: "replaces everything that this computer does at certain times. With `sepulkit automation`, \
               you'd see what comes later",
        is_remote: false,
        is_guess: false,
        rules: &[("crontab", "!-l !-r !-e !-V !-T")],
    },
    Group {
        does: "replaces the list of folders with programs, for every program on this computer",
        is_remote: false,
        is_guess: false,
        rules: &[
            ("setx", "... path *"),
            ("set-itemproperty new-itemproperty", "*\\Environment path"),
            (
                "[environment]::setenvironmentvariable",
                "path * * !Process !process",
            ),
        ],
    },
    Group {
        does: "shuts the computer down, and other programs may lose what isn't saved",
        is_remote: false,
        is_guess: false,
        rules: &[
            ("shutdown", "!-a !/a !-c"),
            (
                "reboot poweroff halt logoff restart-computer stop-computer",
                "",
            ),
            ("systemctl", "reboot | poweroff | halt"),
            ("init telinit", "0 | 6"),
        ],
    },
    Group {
        does: RIGHTS,
        is_remote: false,
        is_guess: false,
        rules: &[
            // Another folder may be one that the user trusts.
            ("sepulkit", "trust | approve | allow | move"),
            (
                "sepulkit",
                "allow-all ... on | allow-all ... reset | yolo ... on | yolo ... reset | ... --allow-all \
                 | ... --yolo",
            ),
            // For its own ones, an agent has the tool `ext`, which asks about privileges.
            (
                "sepulkit",
                "extension add | extension on | extension run | extension secret | extensions add \
                 | extensions on | extensions run | extensions secret",
            ),
            (
                "sepulkit",
                "new --yes | new -y | chat --yes | chat -y | prompt --yes | prompt -y | wait --yes | wait -y",
            ),
        ],
    },
    Group {
        does: ACCOUNT,
        is_remote: false,
        is_guess: false,
        rules: &[("sepulkit", "sign-in | sign-out")],
    },
    Group {
        does: SOURCES,
        is_remote: false,
        is_guess: false,
        rules: &[
            ("sepulkit", "source add | source remove | source rm"),
            ("sepulkit", "sources add | sources remove | sources rm"),
        ],
    },
    Group {
        does: DEVICES,
        is_remote: false,
        is_guess: false,
        rules: &[
            ("sepulkit", "pair | devices revoke | devices rights"),
            ("sepulkit", "devices rename | devices forget"),
        ],
    },
    Group {
        does: COSTS,
        is_remote: false,
        is_guess: false,
        rules: &[("sepulkit", "settings ... on | settings ... off")],
    },
    Group {
        does: SESSIONS,
        is_remote: false,
        is_guess: false,
        rules: &[("sepulkit", "delete | rm")],
    },
    Group {
        // Without that, `sepulkit` only says that it isn't certain who it was. And the host knows whether the user has
        // agreed.
        does: "can also take back what somebody else has written",
        is_remote: false,
        is_guess: false,
        rules: &[("sepulkit", "changes --sure")],
    },
    Group {
        does: "deletes an extension with everything that it has saved",
        is_remote: false,
        is_guess: false,
        rules: &[(
            "sepulkit",
            "extension remove | extension rm | extensions remove | extensions rm",
        )],
    },
    Group {
        // Changing to another version isn't here. It can be undone, and Sepulkit does that by itself if
        // the version has trouble.
        does: AGENTS,
        is_remote: false,
        is_guess: false,
        rules: &[
            ("pkill killall taskkill stop-process", "... sepulkit*"),
            (
                "sepulkit",
                "stop-host | service remove | handover --now | update --now | install --now",
            ),
            (
                "sepulkit",
                "versions interrupt | version interrupt | versions back --now | version back --now \
                 | versions undo --now | version undo --now",
            ),
        ],
    },
    Group {
        does: "changes whether Sepulkit starts with Windows",
        is_remote: false,
        is_guess: false,
        rules: &[("sepulkit", "autostart on | autostart off")],
    },
    Group {
        does: "ends all agents and removes Sepulkit from this computer",
        is_remote: false,
        is_guess: false,
        rules: &[("sepulkit", "uninstall")],
    },
    Group {
        does: "decides for you how a new version of Sepulkit goes on",
        is_remote: false,
        is_guess: false,
        rules: &[(
            "sepulkit",
            "versions wait | version wait | versions cancel | version cancel",
        )],
    },
    Group {
        does: "sends mail",
        is_remote: false,
        is_guess: false,
        rules: &[
            (
                "send-mailmessage send-mgusermail send-mgusermessage sendmail msmtp swaks",
                "",
            ),
            ("git", "send-email"),
            ("mail mailx s-nail", "-s | --subject | ... *@*"),
            ("mutt neomutt", "-s | -a | ... *@*"),
            ("resend", "emails send"),
            ("aws", "ses send-* | sesv2 send-*"),
        ],
    },
    Group {
        does: "sends a message to everybody who has subscribed to it",
        is_remote: true,
        is_guess: false,
        rules: &[("aws", "sns publish")],
    },
];

/// Options in front of the subcommand that take a value. Without knowing them, the value would
/// look like the subcommand.
const VALUES: &[(&str, &str)] = &[
    (
        "git",
        "-C -c --git-dir --work-tree --namespace --exec-path --config-env",
    ),
    ("gh glab", "-R --repo --hostname"),
    ("sepulkit", "--on --id -m --model -f --folder --attach"),
    (
        "npm",
        "--prefix -C -w --workspace --registry --tag --userconfig --otp",
    ),
    (
        "pnpm yarn bun",
        "--prefix -C --dir --cwd --filter -F --registry --tag --otp",
    ),
    ("cargo", "-C -Z --config --color --manifest-path"),
    (
        "docker podman nerdctl docker-compose podman-compose",
        "-c --context -H --host --config -l --log-level -f --file -p --project-name --profile \
         --env-file --project-directory --platform",
    ),
    (
        "terraform tofu terragrunt",
        "-chdir -var -var-file -target -replace -state -state-out -backup -lock-timeout \
         -parallelism",
    ),
    ("rsync", RSYNC_VALUES),
    ("scp", "-P -i -o -F -l -c -J -S -X -D"),
    ("zip", "-b -n -t -tt -x -i -P -s -O"),
    (
        "rclone",
        "--config --filter --filter-from --exclude --exclude-from --include --include-from \
         --files-from --transfers --checkers --bwlimit --tpslimit --log-file --log-level \
         --backup-dir --suffix --max-delete --max-age --min-age --max-size --min-size --stats",
    ),
    ("gsutil", "-o -h -u -x"),
    (
        "curl curlie",
        "-X -H -d -b -c -o -u -A -e -F -T -m -w -D -E -K -U -x -r -C -z -y -Y -Q -P --request \
         --header --data --data-raw --data-binary --data-ascii --data-urlencode --json --cookie \
         --cookie-jar --output --output-dir --user --user-agent --referer --form --form-string \
         --max-time --write-out --upload-file --dump-header --cert --cert-type --key --key-type \
         --pass --cacert --capath --ciphers --config --proxy --proxy-user --proxy-header --noproxy \
         --preproxy --socks4 --socks5 --socks5-hostname --range --continue-at --time-cond \
         --limit-rate --rate --speed-limit --speed-time --connect-timeout --retry --retry-delay \
         --retry-max-time --max-redirs --max-filesize --resolve --connect-to --interface \
         --local-port --dns-servers --url-query --unix-socket --abstract-unix-socket --aws-sigv4 \
         --oauth2-bearer --stderr --trace --trace-ascii --netrc-file --variable",
    ),
    (
        "wget",
        "-O -o -a -i -P -e -t -T -w -Q -U -l -A -R -D -I -X -B --output-document --output-file \
         --append-output --input-file --directory-prefix --execute --tries --timeout --wait \
         --quota --limit-rate --user --password --user-agent --referer --header --method \
         --body-data --body-file --post-data --post-file --ca-certificate --certificate \
         --private-key --load-cookies --save-cookies --base --level --accept --reject --domains",
    ),
    (
        "http https xh",
        "-a --auth -A --auth-type --bearer --session --session-read-only -o --output -p --print \
         --pretty -s --style --format-options --timeout --proxy --verify --cert --cert-key \
         --max-redirects --interface --resolve",
    ),
    (
        "oras",
        "-u --username -p --password --config --registry-config -a --annotation --annotation-file \
         --artifact-type --concurrency",
    ),
    (
        "kubectl oc",
        "-n --namespace --context --kubeconfig --cluster --user --token -s --server",
    ),
    ("helm", "-n --namespace --kube-context --kubeconfig"),
    (
        "aws",
        "--profile --region --endpoint-url --output --ca-bundle --exclude --include --acl \
         --cache-control --content-type --storage-class --metadata --sse --source-region",
    ),
    ("gcloud", "--project --account --configuration --format"),
    ("az", "--subscription --output -o"),
    ("make", "-C -f -I -o -W --directory --file --makefile"),
    ("just", "-d -f --justfile --working-directory"),
    ("task", "-d -t --dir --taskfile"),
    ("mvn mvnw", "-f -pl -P -s"),
    ("gradle gradlew", "-p -b --project-dir"),
    ("redis-cli", "-h -p -a -n -u --user --pass"),
    ("dropdb", "-h -p -U -O --host --port --username"),
    ("mysqladmin", "-h -P -u --host --port --user"),
    (
        "vercel netlify wrangler firebase",
        "--token -t --scope --cwd --project -P --site -s --env -e",
    ),
];

const RSYNC_VALUES: &str = "-e -f -M -T -B --rsh --rsync-path --exclude --include --filter \
     --exclude-from --include-from --files-from --log-file --log-file-format --out-format \
     --partial-dir --backup-dir --temp-dir --compare-dest --copy-dest --link-dest --suffix \
     --password-file --max-delete --max-size --min-size --bwlimit --timeout --contimeout --port \
     --address --sockopts --block-size --chmod --chown --usermap --groupmap --modify-window \
     --compress-level --compress-choice --skip-compress --info --debug --iconv --protocol";

/// These take several short options at once, and the last one can have a value: `curl -so file`
const WITH_LETTERS: &str =
    "curl curlie wget http https xh rsync scp gsutil make dropdb oras sepulkit";

/// Programs whose arguments say which server they talk to. For all others, the address of one is about
/// something else: `terraform apply -var origin=http://localhost`
const TALKING: &str = "curl curlie wget http https xh invoke-restmethod invoke-webrequest aws az gsutil \
     gcloud azcopy rclone rsync s3cmd mc s5cmd vault argocd npm pnpm yarn bun skopeo crane gcrane \
     regctl dotnet nuget consul etcdctl kafka-topics kafka-topics.sh";

/// Programs that talk to the cluster in the settings of `kubectl`.
const CLUSTERED: [&str; 7] = [
    "kubectl", "oc", "helm", "skaffold", "ko", "kompose", "devspace",
];

/// Programs for disks that also take a file with the image of one.
const FOR_IMAGES: &str = "mkfs* mke2fs mkswap wipefs sfdisk sgdisk fdisk parted";

/// With nothing but these options, they only show something.
const SHOWING: &[(&str, &str)] = &[
    (
        "sgdisk",
        "-p --print -v --verify -i --info -L --list-types -b --backup -O --print-mbr -P --pretend",
    ),
    (
        "sfdisk",
        "-l --list -d --dump -J --json -V --verify -F --list-free -s --show-size -g --show-geometry \
         -T --list-types",
    ),
    (
        "wipefs",
        "-p --parsable -J --json -O --output -i --noheadings",
    ),
];

/// Where programs publish something. If none of these says it, nobody knows.
const DESTINATIONS: &[(&str, &[&str], ByName)] = &[
    ("docker nerdctl", &["-t", "--tag"], ByName::After("push")),
    ("oras", &[], ByName::After("push")),
    // Here, the first one is only what it's called on this computer.
    ("podman buildah", &["-t", "--tag"], ByName::Last),
    ("skopeo crane gcrane regctl helm", &[], ByName::Last),
    (
        "npm pnpm yarn bun lerna nx rush",
        &["--registry"],
        ByName::Never,
    ),
    (
        "twine poetry uv flit hatch pdm maturin",
        &[
            "-r",
            "--repository",
            "--repo",
            "--repository-url",
            "--publish-url",
            "--index",
        ],
        ByName::Never,
    ),
    (
        "dotnet nuget choco",
        &["-s", "--source", "-Source"],
        ByName::Never,
    ),
    ("gem", &["--host"], ByName::Never),
    ("cargo", &["--index"], ByName::Never),
    ("mvn mvnw", &["-DaltDeploymentRepository"], ByName::Never),
];

/// Which word has the registry in it if no option says where something goes: `docker push host/image`
enum ByName {
    Never,
    /// The one after this word. If that isn't there, it's the last one.
    After(&'static str),
    Last,
}

/// What a program meets when it starts.
pub struct Around<'a> {
    /// The environment variables.
    pub variable: &'a dyn Fn(&str) -> Option<String>,
    /// What comes through the pipe.
    pub input: &'a [String],
    /// Whether it runs on another computer. There, that one is `localhost`.
    pub is_remote: bool,
    /// The cluster that `kubectl` talks to if it isn't told another one.
    pub cluster: &'a dyn Fn() -> Option<String>,
}

/// Returns what a program does that can't be undone, and the part of its arguments that says so.
pub fn look_up(
    program: &str,
    arguments: &[String],
    around: &Around,
) -> Option<(String, &'static str)> {
    if asks_for_help(program, arguments)
        || only_shows(program, arguments)
        || !around.is_remote && is_about_an_image(program, arguments)
    {
        return None;
    }
    let words = words(program, arguments);
    let without_values = without_values(&words, arguments);
    // They start something on a server. It doesn't get the variables from here.
    let is_away = ["gh", "glab"].contains(&program);
    let variable = |name: &str| (around.variable)(name).filter(|_| !is_away);
    // On another computer, `LOCAL=1` is about that one.
    let is_elsewhere = is_away || around.is_remote;
    let is_told_to_try =
        || is_told_to_try(given_to_script(program, arguments), is_elsewhere, &variable);
    let is_here =
        |is_script| !around.is_remote && concerns_only_this_computer(program, arguments, is_script);
    let is_harmless = || match program {
        _ if around.is_remote => false,
        _ if CLUSTERED.contains(&program) => {
            is_in_local_cluster(program, arguments, around.cluster)
        }
        "ansible-playbook" => is_for_this_computer(arguments),
        // An option is stronger than this variable.
        "aws" if value(arguments, &["--endpoint-url"]).is_none() => {
            let address = (around.variable)("AWS_ENDPOINT_URL").unwrap_or_default();
            host(&address).is_some_and(is_this_computer)
        }
        _ => TALKING.split_whitespace().any(|it| it == program) && is_here(false),
    };
    for group in GROUPS {
        for (programs, patterns) in group.rules {
            let is_it = |name: &str| match name.strip_prefix('@') {
                Some(name) => is_script(program, name),
                None => fits(program, name),
            };
            if !programs.split(' ').any(is_it) {
                continue;
            }
            let is_fine = match group.does {
                // It only matters where that goes to.
                PUBLISHES => stays_private(program, &words, arguments, around),
                _ if group.is_guess => {
                    is_for_practice(program) || is_here(true) || is_told_to_try()
                }
                _ => group.is_remote && is_harmless(),
            };
            if is_fine {
                break;
            }
            // If only a name says what it does, that's also what says that it isn't the real thing.
            // Another name next to it still is.
            let guessed: Vec<&str>;
            let words = match group.is_guess {
                false => &words,
                true => {
                    let real = words.iter().map(|word| match is_for_practice(word) {
                        true => "",
                        false => *word,
                    });
                    guessed = real.collect();
                    &guessed
                }
            };
            for pattern in patterns.split('|') {
                let without_values = without_values.filter(|_| !group.is_guess);
                if let Some(culprit) = matches(pattern, words, arguments)
                    .or_else(|| matches(pattern, without_values?, arguments))
                    && !(group.does == DATABASE && is_for_tests(arguments, around.variable))
                {
                    return Some((culprit, group.does));
                }
            }
        }
    }
    match program {
        "git" => force_push(&words, arguments).or_else(|| {
            // Without a word of its own, this is like `gc --prune=now`.
            let is_now = |argument: &String| {
                let argument = argument.to_lowercase();
                argument.starts_with("gc.")
                    && argument.contains("expire")
                    && ["=now", "=all"].iter().any(|end| argument.ends_with(end))
            };
            let prunes = words.first() == Some(&"gc") && arguments.iter().any(is_now);
            prunes.then(|| ("gc".into(), COMMITS))
        }),
        "terraform" | "tofu" | "terragrunt" | "pulumi" => {
            // An answer that's already there is as good as no question.
            let mut answers = around.input.iter().flat_map(|text| text.lines());
            let is_answered = answers.any(|line| line.trim() == "yes");
            let mut words = words.iter();
            let changes = words.find(|word| ["apply", "up"].contains(word))?;
            is_answered.then(|| ((*changes).into(), CLOUD))
        }
        // `Get-Process sepulkit* | Stop-Process`
        "stop-process" => {
            let mut names = around.input.iter();
            let name = names.find(|name| name.to_lowercase().starts_with("sepulkit"))?;
            Some((name.clone(), AGENTS))
        }
        "kill" => {
            // As the first argument, it's a signal.
            let is_all = arguments.len() > 1 && arguments.last().is_some_and(|it| it == "-1");
            is_all.then(|| ("-1".into(), "ends everything that runs in your name"))
        }
        "gh" | "glab" => {
            let is_open = |argument: &String| {
                ["private=false", "visibility=public"].contains(&argument.as_str())
            };
            if words.first() == Some(&"api") && arguments.iter().any(is_open) {
                return Some(("api".into(), PUBLISHES));
            }
            let is_reference = |argument: &String| argument.contains("git/refs");
            if words.first() == Some(&"api")
                && arguments.iter().any(is_reference)
                && arguments
                    .iter()
                    .any(|argument| argument.ends_with("force=true"))
            {
                return Some(("api".into(), OVERWRITES));
            }
            let is_mutation =
                |argument: &String| argument.contains("mutation") && has_deletion(argument);
            let deletes = words.first() == Some(&"api")
                && (sends_delete(arguments) || arguments.iter().any(is_mutation));
            deletes.then(|| ("api".into(), "deletes something on a server"))
        }
        "curl" | "curlie" | "wget" | "http" | "https" | "xh" | "invoke-restmethod"
        | "invoke-webrequest" => {
            // Without an address, nobody knows where it goes.
            let has_name = |word: &str| word.split('/').next().unwrap_or_default().contains('.');
            let mut addresses = arguments.iter().filter_map(|argument| host(argument));
            let is_known = around.is_remote
                || addresses.any(has_name)
                || words.iter().any(|word| has_name(word));
            let is_short = ["http", "https", "xh", "curlie"].contains(&program)
                && words
                    .first()
                    .is_some_and(|word| word.eq_ignore_ascii_case("delete"));
            let deletes = is_known && (is_short || sends_delete(arguments)) && !is_harmless();
            deletes.then(|| ("DELETE".into(), "deletes something on a server"))
        }
        "rsync" | "aws" | "gsutil" | "gcloud" | "azcopy" | "rclone" => {
            let mut places = synced(program, arguments)?.into_iter();
            let to = places.find(|to| is_on_server(to) && !is_harmless())?;
            Some((to, "deletes what's only on the server"))
        }
        "sepulkit" if is_talk(&words) => decision(around.input),
        "format" => {
            let is_drive = |word: &&&str| word.len() == 2 && word.ends_with(':');
            let drive = words.iter().find(is_drive)?;
            Some(((*drive).into(), "deletes everything on that drive"))
        }
        _ => {
            let culprit = drops_data(program, &words, arguments, around)?;
            Some((culprit, "deletes data from a database"))
        }
    }
}

/// Whether `sepulkit` does something with automations. What that is depends on much more than words.
pub fn is_about_automations(arguments: &[String]) -> bool {
    let words = words("sepulkit", arguments);
    let mut names = ["automation", "automations"].into_iter();
    names.any(|name| words.first() == Some(&name))
}

/// Whether `sepulkit` may give work to an agent, or choose a model. Who gets it, what the user has allowed there,
/// and where the model is from, only the host can say.
pub fn may_give_work(arguments: &[String], input: &[String]) -> bool {
    let words = words("sepulkit", arguments);
    // `-m`, `--model` or `-sm`. Whoever reads it exactly finds out if it's something else.
    let may_choose = || {
        let mut options = arguments.iter().filter(|it| it.starts_with('-'));
        options.any(|option| option.contains('m'))
    };
    match words.first() {
        // It can begin with another model, also if nobody says anything yet.
        Some(&"chat") if may_choose() => true,
        // It gets its prompts through the pipe.
        _ if is_talk(&words) => !input.is_empty(),
        Some(word) => ["new", "chat", "prompt", "ask", "model", "models"].contains(word),
        None => false,
    }
}

/// Whether this opens a conversation with an agent.
fn is_talk(words: &[&str]) -> bool {
    matches!(words, [] | ["open", ..] | ["chat"])
}

/// Finds what only the user should decide in the lines that a conversation with an agent gets.
fn decision(said: &[String]) -> Option<(String, &'static str)> {
    const DECISIONS: [(&str, &str); 10] = [
        ("y", RIGHTS),
        ("yes", RIGHTS),
        ("/allow-all", RIGHTS),
        ("/yolo", RIGHTS),
        ("/trust", RIGHTS),
        ("/move", RIGHTS),
        ("/sign-in", ACCOUNT),
        ("/sign-out", ACCOUNT),
        ("/settings", COSTS),
        ("/delete", SESSIONS),
    ];
    // `printf 'y\n/wait\n'` as well.
    let mut lines = said.iter().flat_map(|text| text.split(['\n', '\r']));
    let lines = lines.by_ref().flat_map(|line| line.split(r"\n"));
    let mut starts = lines.filter_map(|line| line.split_whitespace().next());
    starts.find_map(|start| {
        let mut decisions = DECISIONS.iter();
        let (word, does) = decisions.find(|(word, _)| start.eq_ignore_ascii_case(word))?;
        Some(((*word).into(), *does))
    })
}

/// What a script of the project gets. `npm` keeps all options for itself that don't come behind `--`.
fn given_to_script<'a>(program: &str, arguments: &'a [String]) -> &'a [String] {
    let runs = |word: &&str| ["run", "run-script"].contains(word);
    if program != "npm" || !words(program, arguments).first().is_some_and(runs) {
        return arguments;
    }
    let dashes = arguments.iter().position(|argument| argument == "--");
    dashes.map_or(&[], |at| &arguments[at..])
}

/// Whether it only says what it would do.
pub fn is_only_a_test(program: &str, arguments: &[String]) -> bool {
    let arguments = given_to_script(program, arguments);
    // Whatever comes behind some letters is their value: `-Cinfra`
    let has = |short: char, with_values: &str| {
        arguments.iter().any(|argument| {
            let letters = argument.strip_prefix('-').unwrap_or_default();
            let mut letters = letters.chars().take_while(|it| !with_values.contains(*it));
            !argument.starts_with("--") && letters.any(|letter| letter == short)
        })
    };
    let is_shorthand = match program {
        "rsync" => has('n', "efMBT"),
        "make" => has('n', "CfIjloW"),
        "wipefs" | "sfdisk" => has('n', "otLNXY"),
        "apt" | "apt-get" | "aptitude" => has('s', "oct"),
        "cargo" => has('n', "pFjZC"),
        "robocopy" => arguments.iter().any(|it| it.eq_ignore_ascii_case("/l")),
        _ => false,
    };
    is_shorthand
        || turned_on(arguments).any(|argument| {
            let argument = argument.to_lowercase();
            match argument.split_once(['=', ':']) {
                Some(("--dry-run", value)) => !OFF.contains(&value),
                Some(("-whatif", value)) => value == "true",
                _ => [
                    "--dry-run",
                    "--dryrun",
                    "--dry",
                    "--what-if",
                    "-whatif",
                    "--help",
                    "--simulate",
                    "--just-print",
                    "--no-act",
                    "--pretend",
                ]
                .contains(&&*argument),
            }
        })
}

const OFF: [&str; 5] = ["false", "none", "no", "off", "0"];

/// The arguments without an option such as `--dry-run false`.
fn turned_on(arguments: &[String]) -> impl Iterator<Item = &String> {
    let nexts = arguments.iter().skip(1).map(Some).chain([None]);
    let all = arguments.iter().zip(nexts);
    all.filter(|(_, next)| !next.is_some_and(|next| OFF.contains(&&**next)))
        .map(|(argument, _)| argument)
}

/// Whether it only shows how to use a program. `-h` can also be in front of the name of a computer, but
/// then it isn't the last one.
fn asks_for_help(program: &str, arguments: &[String]) -> bool {
    /// For these, it's something else.
    const OTHERS: &str = "shutdown halt poweroff reboot rsync http https xh";
    let last = arguments.last().map(String::as_str).unwrap_or_default();
    ["-h", "-help", "-?", "/?"].contains(&last) && !OTHERS.split(' ').any(|it| it == program)
        || last == "--help"
        || last == "help" && program == "aws"
        || ["--version", "-V"].contains(&last) && arguments.len() == 1
}

/// Whether a program for disks only shows what's on one.
fn only_shows(program: &str, arguments: &[String]) -> bool {
    let Some((_, showing)) = SHOWING.iter().find(|(name, _)| *name == program) else {
        return false;
    };
    let options = arguments.iter().filter(|it| is_option(it));
    let mut names = options.map(|it| it.split('=').next().unwrap_or_default());
    let is_known = |name: &str| showing.split_whitespace().any(|it| it == name);
    match program {
        "wipefs" => names.all(is_known),
        // Without any, `sfdisk` does what comes through the pipe.
        _ => names.next().is_some_and(is_known) && names.all(is_known),
    }
}

/// Whether it's not about a disk, but about a file with the image of one. Only that's a file like any
/// other.
pub fn is_about_an_image(program: &str, arguments: &[String]) -> bool {
    let mut given = arguments.iter().filter(|it| !is_option(it)).peekable();
    FOR_IMAGES.split(' ').any(|name| fits(program, name))
        && given.peek().is_some()
        && given.all(|it| {
            let has_drive = it.len() <= 3 && it.chars().nth(1) == Some(':');
            !it.starts_with("/dev/")
                && !it.starts_with(r"\\")
                && !it.contains(UNKNOWN)
                && !has_drive
        })
}

/// Whether somebody's own script or task is told not to do the real thing. That's a guess, too.
fn is_told_to_try(
    arguments: &[String],
    is_away: bool,
    variable: &dyn Fn(&str) -> Option<String>,
) -> bool {
    const OPTIONS: [&str; 5] = ["--check", "--list", "--status", "--diff", "--plan"];
    const WORDS: [&str; 7] = ["help", "status", "logs", "plan", "diff", "check", "list"];
    const VARIABLES: [&str; 2] = ["DRY_RUN", "DRYRUN"];
    const PLACES: [&str; 4] = ["ENV", "ENVIRONMENT", "STAGE", "TARGET"];
    let is_on = |value: &str| ["1", "true", "yes", "on", "y"].contains(&&*value.to_lowercase());
    let is_for_real = is_away || is_for_real(arguments);
    // `gh workflow run x -f dry_run=true` as well.
    let is_set = |argument: &String| {
        let set = argument.split_once('=');
        set.is_some_and(|(name, value)| {
            let name = name.to_uppercase().replace('-', "_");
            let is_it = VARIABLES.contains(&&*name) || name == "LOCAL" && !is_for_real;
            is_it && is_on(value)
        })
    };
    let mut names = VARIABLES.iter();
    // Only a script gets words like these. For `make`, each of them is one more thing to do.
    let is_word = |word: &String| arguments.len() == 1 && WORDS.contains(&word.as_str());
    // `-DryRun` in PowerShell
    let is_dry = |it: &String| is_option(it) && it.replace('-', "").eq_ignore_ascii_case("dryrun");
    let mut all = turned_on(arguments);
    all.any(|it| OPTIONS.contains(&it.as_str()) || is_dry(it) || is_set(it) || is_word(it))
        // With something behind it, it's the one that gets deployed.
        || arguments.last().is_some_and(|last| last == "--version")
        || names.any(|name| variable(name).is_some_and(|value| is_on(&value)))
        // `ENV=local ./deploy.sh` and `LOCAL=1 ./deploy.sh`
        || !is_for_real
            && (PLACES.iter().any(|name| variable(name).is_some_and(|value| value == "local"))
                || variable("LOCAL").is_some_and(|value| is_on(&value)))
}

/// Whether what's published only gets to a registry for tests, to one in the user's own network, or
/// into a folder. All places that are named have to be like that.
fn stays_private(program: &str, words: &[&str], arguments: &[String], around: &Around) -> bool {
    /// What `podman` puts into a file or a folder.
    const FILES: [&str; 6] = [
        "docker-archive:",
        "oci-archive:",
        "docker-daemon:",
        "containers-storage:",
        "oci:",
        "dir:",
    ];
    let mut known = DESTINATIONS.iter();
    let known = known.find(|(names, ..)| names.split(' ').any(|name| name == program));
    let Some((_, options, by_name)) = known else {
        return false;
    };
    let mut places = values(arguments, options);
    let is_node = options.contains(&"--registry");
    if is_node && places.is_empty() {
        let own = ["npm_config_registry", "NPM_CONFIG_REGISTRY"];
        places.extend(own.iter().find_map(|name| (around.variable)(name)));
    } else if places.is_empty() {
        let name = match by_name {
            ByName::Never => None,
            ByName::Last => words.last(),
            ByName::After(word) if words.contains(word) => {
                words.iter().skip_while(|it| *it != word).nth(1)
            }
            ByName::After(_) => words.last(),
        };
        places.extend(name.map(ToString::to_string));
    }
    let is_folder = |place: &str| {
        options.contains(&"--source") && (place.contains(['/', '\\']) || place.starts_with('.'))
    };
    // `192.168.1.5:5000/app`
    let has_registry = |image: &str| image.contains('/') && is_private(computer(image));
    let is_fine = |place: &String| match host(place) {
        Some(host) => is_private(host),
        None if is_node => false,
        None => {
            ["testpypi", "test"].contains(&place.as_str())
                || is_folder(place)
                || has_registry(place)
                || !matches!(by_name, ByName::Never)
                    && FILES.iter().any(|start| place.starts_with(start))
        }
    };
    !places.is_empty() && places.iter().all(is_fine)
}

/// Whether only this computer or the user's own network has it, or everybody knows that it's for tests.
pub fn is_private(host: &str) -> bool {
    const ENDS: [&str; 4] = [".local", ".lan", ".internal", ".home.arpa"];
    let address = host.parse::<Ipv4Addr>();
    is_this_computer(host)
        || address.is_ok_and(|address| address.is_private())
        || ENDS
            .iter()
            .any(|end| host.len() > end.len() && host.ends_with(end))
        || host == "test.pypi.org"
}

/// The computer in `https://host:80/x`, `host:80/x` or `host`.
pub fn computer(address: &str) -> &str {
    let start = address.split('/').next().unwrap_or_default();
    host(address).unwrap_or_else(|| start.split(':').next().unwrap_or_default())
}

/// Whether a text in GraphQL has a field such as `deleteIssue`. What's in quotes is only a text.
fn has_deletion(query: &str) -> bool {
    let query = query.replace("\\\"", "");
    let code = query.split('"').step_by(2);
    let mut words = code.flat_map(|code| code.split(|char: char| !char.is_alphanumeric()));
    words.any(|word| {
        let what = word.strip_prefix("delete");
        what.is_some_and(|what| what.starts_with(char::is_uppercase))
    })
}

fn is_local_cluster(name: &str) -> bool {
    const CLUSTERS: [&str; 6] = [
        "docker-desktop",
        "minikube",
        "rancher-desktop",
        "orbstack",
        "colima",
        "microk8s",
    ];
    CLUSTERS.contains(&name) || name.starts_with("kind-") || name.starts_with("k3d-")
}

/// Whether `ansible-playbook` only changes this computer: `-i localhost,` or `-c local`
fn is_for_this_computer(arguments: &[String]) -> bool {
    let computers = value(arguments, &["-i", "--inventory", "-l", "--limit"]).unwrap_or_default();
    let mut computers = computers
        .split(',')
        .filter(|name| !name.is_empty())
        .peekable();
    value(arguments, &["-c", "--connection"]).is_some_and(|it| it == "local")
        || computers.peek().is_some() && computers.all(is_name_of_this_computer)
}

/// Whether a program changes a cluster on this computer: one that it's told, or else the one in its
/// settings.
pub fn is_in_local_cluster(
    program: &str,
    arguments: &[String],
    cluster: &dyn Fn() -> Option<String>,
) -> bool {
    let server = value(arguments, &["--server", "--kube-apiserver"]);
    let server = server.or_else(|| value(arguments, &["-s"]).filter(|_| program != "helm"));
    let given = value(arguments, &["--context", "--kube-context", "--cluster"]);
    CLUSTERED.contains(&program)
        && match (server, given) {
            (Some(server), _) => host(&server).is_some_and(is_this_computer),
            (None, given) => given
                .or_else(cluster)
                .is_some_and(|it| is_local_cluster(&it)),
        }
}

/// The cluster that all commands are about from now on, if a program says so. It's empty if nobody
/// knows which one that is.
pub fn chosen_cluster(program: &str, arguments: &[String]) -> Option<String> {
    let words = words(program, arguments);
    let chosen = match (program, &*words) {
        ("kubectl" | "oc", ["config", "use-context", chosen, ..]) => chosen,
        // Then it only gets another namespace.
        ("kubectl" | "oc", ["config", "set-context", ..])
            if find_option(arguments, "--current").is_some()
                && value(arguments, &["--cluster", "--user"]).is_none() =>
        {
            return None;
        }
        (
            "kubectl" | "oc",
            [
                "config",
                "set-context" | "set-cluster" | "set" | "unset",
                ..,
            ],
        )
        | ("oc", ["login", ..])
        | ("aws", ["eks", "update-kubeconfig", ..])
        | ("az", ["aks", "get-credentials", ..])
        | ("doctl", ["kubernetes", ..])
        | ("eksctl", ["create" | "utils", ..]) => "",
        ("gcloud", words) if words.contains(&"get-credentials") => "",
        ("kubectx", ["-"]) => "",
        ("kubectx", [chosen]) => chosen,
        ("minikube", ["start", ..]) => "minikube",
        ("kind", ["create", "cluster", ..]) => "kind-",
        ("k3d", ["cluster", "create", ..]) => "k3d-",
        _ => return None,
    };
    Some(chosen.into())
}

/// Whether a server on this computer is meant, and no other one. A script may also say `local`.
fn concerns_only_this_computer(program: &str, arguments: &[String], is_script: bool) -> bool {
    if let Some(addresses) = addresses(program, arguments) {
        let is_local = |address: &&str| match host(address) {
            Some(host) => is_this_computer(host),
            None => {
                let start = address.split(['/', '?']).next().unwrap_or_default();
                let name = start.rsplit('@').next().unwrap_or_default();
                // `:3000/x` is enough for some of them.
                name.starts_with(':')
                    || is_this_computer(name.split(':').next().unwrap_or_default())
            }
        };
        return !addresses.is_empty() && addresses.iter().all(is_local);
    }
    if is_script && is_for_real(arguments) {
        return false;
    }
    let mut is_here = false;
    let mut before = "";
    for argument in arguments {
        let previous = mem::replace(&mut before, argument);
        let (name, given) = named(previous, argument);
        // Those with a space in them are texts. A server that listens everywhere is no target.
        if argument.contains(' ') || is_script && given.contains("0.0.0.0") {
            continue;
        }
        // `--local`, and `-Local` in PowerShell
        is_here |= is_script
            && is_option(argument)
            && argument
                .trim_start_matches('-')
                .eq_ignore_ascii_case("local");
        let is_target = is_about_the_target(name);
        match host(given) {
            Some(host) if is_this_computer(host) => is_here |= is_target,
            // Then the one on this computer is only on the way there.
            Some(_) if given.starts_with("http") && !name.to_lowercase().contains("proxy") => {
                return false;
            }
            Some(_) => {}
            None if is_target => {
                // Everything behind that is a path.
                let start = given.split(['/', '\\']).next().unwrap_or_default();
                is_here |= start.split([':', '@', ',']).any(is_name_of_this_computer)
                    || is_script && given == "local";
            }
            None => {}
        }
    }
    is_here
}

/// Whether a script hears that it's not only about this computer: `prod`, `--production` or
/// `CLUSTER=prod`.
fn is_for_real(arguments: &[String]) -> bool {
    const REAL: [&str; 4] = ["prod", "production", "live", "staging"];
    /// With `production`, these only say how something gets built.
    const BUILDING: [&str; 7] = [
        "node-env",
        "mode",
        "build-mode",
        "build-type",
        "build-env",
        "build-target",
        "configuration",
    ];
    let before = [""].into_iter();
    let before = before.chain(arguments.iter().map(String::as_str));
    before.zip(arguments).any(|(before, argument)| {
        let (name, given) = named(before, argument);
        let given = given.trim_start_matches('-');
        let is_built = given == "production" && BUILDING.contains(&&*plain_name(name));
        !is_built && REAL.iter().any(|it| it.eq_ignore_ascii_case(given))
    })
}

/// The addresses that a client for the web gets, or `None` if it's another program.
pub fn addresses<'a>(program: &str, arguments: &'a [String]) -> Option<Vec<&'a str>> {
    let mut words = words(program, arguments);
    match program {
        "curl" => words.extend(arguments.windows(2).filter_map(|pair| {
            let is_it = pair[0] == "--url";
            is_it.then_some(pair[1].as_str())
        })),
        "wget" => {}
        // What comes behind the address is for the server.
        "http" | "https" | "xh" | "curlie" => {
            words.retain(|word| {
                !word.chars().all(|char| char.is_ascii_alphabetic()) || is_this_computer(word)
            });
            words.truncate(1);
        }
        "invoke-restmethod" | "invoke-webrequest" => {
            let parameters = Parameters::new(arguments);
            let address = parameters.get("uri");
            let address = address.or_else(|| parameters.plain.first().copied());
            return Some(address.into_iter().collect());
        }
        _ => return None,
    }
    // The value of an option that isn't known here can be among them.
    let is_address = |word: &&str| {
        let is_file = word.starts_with(['@', '.', '/', '{', '-']);
        !is_file && word.contains(['.', ':'])
            || is_this_computer(word.split('/').next().unwrap_or_default())
    };
    words.retain(is_address);
    Some(words)
}

/// What an argument is called, as in `--host=x`, `HOST=x` or `--host x`. The name is empty if it's only
/// itself.
fn named<'a>(before: &'a str, argument: &'a str) -> (&'a str, &'a str) {
    let is_name = |text: &str| {
        !text.is_empty()
            && text
                .chars()
                .all(|it| it.is_alphanumeric() || "-_.".contains(it))
    };
    match argument.split_once('=') {
        Some((name, value)) if is_name(name) => (name, value),
        _ if before.len() > 2 && is_option(before) && !before.contains('=') => (before, argument),
        _ => ("", argument),
    }
}

/// Whether something with this name says where all of it goes. A whole can have many parts, as in
/// `--redis-host` or `DB=localhost`, and these say nothing about the rest.
fn is_about_the_target(name: &str) -> bool {
    const TARGETS: &str = "host hosts hostname server servers address addr url uri endpoint endpoints \
         endpoint-url s3-endpoint blob-endpoint base-url api-url deploy-host deploy-target deploy-url \
         bootstrap-server bootstrap-servers http-addr target to remote registry domain env environment \
         stage network node rpc rpc-url provider api ssh dest destination ip machine computername img \
         image";
    let name = plain_name(name);
    name.is_empty() || TARGETS.split_whitespace().any(|it| it == name)
}

/// `node-env` for `NODE_ENV` and for `--node-env`.
fn plain_name(name: &str) -> String {
    let name = name.trim_start_matches('-').to_lowercase();
    name.replace(['_', '.'], "-")
}

/// The computer in an address such as `https://me@example.com:80/x`.
fn host(address: &str) -> Option<&str> {
    let (_, rest) = address.split_once("://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = rest[..end].rsplit('@').next()?;
    match host.strip_prefix('[') {
        Some(host) => host.split(']').next(),
        None => host.split(':').next(),
    }
}

/// The same for something that's certainly the name of a computer.
fn is_this_computer(name: &str) -> bool {
    // Nobody else can have such a name.
    let ends = [".localhost", ".test"];
    is_name_of_this_computer(name) || ends.iter().any(|end| name.to_lowercase().ends_with(end))
}

fn is_name_of_this_computer(name: &str) -> bool {
    let name = name.to_lowercase();
    [
        "localhost",
        "127.0.0.1",
        "0.0.0.0",
        "::1",
        "(localdb)",
        "(local)",
        // The same, seen from a container.
        "host.docker.internal",
    ]
    .contains(&&*name)
}

/// Whether a name says that it isn't the real thing, such as `deploy:local`, `release-notes` or
/// `publishLocal`, but not `deploy:skip-tests`.
fn is_for_practice(name: &str) -> bool {
    const HARMLESS: &str = "local locally dry dryrun test tests check verify validate lint preview \
         plan diff notes changelog draft drafter status log logs list info help";
    const NEGATIONS: [&str; 3] = ["no", "skip", "without"];
    let mut words = String::new();
    let mut was_small = false;
    for char in name.chars() {
        if was_small && char.is_uppercase() {
            words.push(' ');
        }
        was_small = char.is_lowercase();
        words.extend(char.to_lowercase());
    }
    let words = words.split(|char: char| !char.is_alphanumeric());
    let words: Vec<&str> = words.collect();
    let is_harmless = |word: &str| HARMLESS.split_whitespace().any(|harmless| harmless == word);
    let mut before = "";
    let is_any = words.iter().any(|word| {
        let is_it = is_harmless(word) && !NEGATIONS.contains(&before);
        before = word;
        is_it
    });
    // That one only counts it up, but `deploy-version` puts one online.
    is_any || words.contains(&"release") && words.contains(&"version")
}

/// Variables that say which database is meant.
const DATABASES: [&str; 8] = [
    "RAILS_ENV",
    "RACK_ENV",
    "MIX_ENV",
    "NODE_ENV",
    "APP_ENV",
    "DJANGO_SETTINGS_MODULE",
    "DATABASE_URL",
    "PGDATABASE",
];

/// Whether a variable can be the reason why nobody gets asked: `DRY_RUN=1`, `FLAGS=--dry-run`,
/// `RUN=echo` or `HOST=localhost`. Without a name, it's about what a script writes.
pub fn can_be_an_excuse(name: &str, values: &[String]) -> bool {
    const OTHERS: &str = "AWS_ENDPOINT_URL KUBECONFIG HELM_KUBECONTEXT npm_config_registry DRY_RUN \
         DRYRUN LOCAL PGHOST MYSQL_HOST";
    /// Instead of what follows, they only do this.
    const MOCKS: [&str; 3] = ["echo", "printf", ":"];
    let is_name = |name: &str| {
        let name = name.strip_prefix("env:").unwrap_or(name);
        let mut names = OTHERS.split_whitespace().chain(DATABASES);
        names.any(|it| it.eq_ignore_ascii_case(name))
    };
    let is_word = |word: &str| {
        is_option(word)
            || word.eq_ignore_ascii_case("/l")
            || word == "local"
            || is_local_cluster(word)
            || is_private(computer(word))
    };
    // `DRY_RUN=1` and `HOST=localhost` can also be arguments.
    let is_pair = |word: &str| {
        let pair = word.split_once('=');
        pair.is_some_and(|(name, value)| is_name(name) || is_word(value))
    };
    let is_one = |value: &String| {
        let mut words = value.split_whitespace();
        let first = words.clone().next();
        first.is_some_and(|it| MOCKS.contains(&it)) || words.any(|it| is_word(it) || is_pair(it))
    };
    is_name(name) || values.iter().any(is_one)
}

/// Whether the database is only there for tests: `RAILS_ENV=test`, `--env=testing`, `-d app_test`.
fn is_for_tests(arguments: &[String], variable: &dyn Fn(&str) -> Option<String>) -> bool {
    // Somebody who's called `test` can have anything.
    const USERS: [&str; 5] = ["-U", "-u", "--user", "--username", "-user"];
    // Of a path or an address, only the end is a name.
    let is_name = |text: &str| says_test(text.rsplit(['/', '\\']).next().unwrap_or_default());
    let is_user = |argument: &str| USERS.contains(&argument.split('=').next().unwrap_or_default());
    let mut follows_user = false;
    arguments.iter().any(|argument| {
        let is_other = mem::replace(&mut follows_user, is_user(argument)) || is_user(argument);
        !is_other && !argument.contains(' ') && is_name(argument)
    }) || DATABASES
        .iter()
        .any(|name| variable(name).is_some_and(|value| is_name(&value)))
}

/// `app_test`, `testing` or `test1`, but not `latest` or `testimonials`.
fn says_test(text: &str) -> bool {
    let lower = text.to_lowercase();
    let mut parts = lower.split(|char: char| !char.is_alphanumeric());
    parts.any(|part| {
        part.starts_with("testing")
            || part.starts_with("test") && !part.starts_with("testi")
            || ["tmp", "temp"].contains(&part)
    })
}

/// Whether a program is a script with that name, such as `deploy.sh` for `deploy`. With a star,
/// `deploy-all.sh` fits as well.
fn is_script(program: &str, name: &str) -> bool {
    const ENDS: [&str; 14] = [
        "", "sh", "bash", "ps1", "py", "js", "mjs", "cjs", "ts", "mts", "rb", "pl", "bat", "cmd",
    ];
    let (given, end) = program.rsplit_once('.').unwrap_or((program, ""));
    let (name, may_go_on) = match name.strip_suffix('*') {
        Some(name) => (name, !end.is_empty()),
        None => (name, false),
    };
    ENDS.contains(&end)
        && given
            .strip_prefix(name)
            .is_some_and(|rest| rest.is_empty() || may_go_on && rest.starts_with(['-', '_']))
}

/// The arguments without options and their values.
pub fn words<'a>(program: &str, arguments: &'a [String]) -> Vec<&'a str> {
    let values = VALUES
        .iter()
        .find(|(programs, _)| programs.split(' ').any(|name| name == program))
        .map_or("", |(_, options)| options);
    let has_letters = WITH_LETTERS.split(' ').any(|name| name == program);
    let has_value = |argument: &str| match has_letters {
        true => takes_next(values, argument).is_some(),
        false => values.split_whitespace().any(|it| it == argument),
    };
    let mut words = Vec::new();
    let mut arguments = arguments.iter().peekable();
    while let Some(argument) = arguments.next() {
        if has_value(argument) {
            arguments.next();
        } else if program == "make" && argument == "-j" {
            // The number may be missing.
            arguments.next_if(|next| next.parse::<u32>().is_ok());
        } else if !is_option(argument) && !(program == "cargo" && argument.starts_with('+')) {
            words.push(argument.as_str());
        }
    }
    words
}

/// The words without those at the start that may be the value of an option that isn't known here, as
/// in `npm --loglevel silent publish`.
pub fn without_values<'a>(words: &'a [&'a str], arguments: &[String]) -> Option<&'a [&'a str]> {
    let is_after_option = |word: &&&str| {
        let at = arguments.iter().position(|argument| argument == **word);
        let before = at.and_then(|at| arguments.get(at.checked_sub(1)?));
        before.is_some_and(|before| is_option(before) && !before.contains('='))
    };
    let count = words.iter().take_while(is_after_option).count();
    (count > 0).then(|| &words[count..])
}

/// Whether a word is what a pattern asks for. Upper and lower case don't matter.
fn fits(word: &str, wanted: &str) -> bool {
    let mut parts = wanted.split('*');
    let start = parts.next().unwrap_or_default();
    let Some(end) = parts.next_back() else {
        return word.eq_ignore_ascii_case(wanted);
    };
    let rest = |word: &str| -> Option<()> {
        let is_start = word.get(..start.len())?.eq_ignore_ascii_case(start);
        let mut rest = word.get(start.len()..)?.to_lowercase();
        for part in parts {
            let at = rest.find(&part.to_lowercase())?;
            rest.drain(..at + part.len());
        }
        (is_start && rest.ends_with(&end.to_lowercase())).then_some(())
    };
    rest(word).is_some()
}

/// Returns the part of the arguments that the pattern is about.
fn matches(pattern: &str, words: &[&str], arguments: &[String]) -> Option<String> {
    let mut culprit = Vec::new();
    let mut rest = words;
    let mut skips = false;
    for token in pattern.split_whitespace() {
        if let Some(option) = token.strip_prefix('!') {
            // `--draft=false` is as good as nothing.
            let found = find_option(arguments, option);
            if found.is_some_and(|found| !found.ends_with("=false")) {
                return None;
            }
        } else if token == "..." {
            skips = true;
        } else if is_option(token) {
            let found = find_option(arguments, token);
            let is_off = |found: &&str| found.ends_with("=false") && !token.contains('=');
            culprit.push(found.filter(|found| !is_off(found))?);
        } else if let Some(option) = token.strip_prefix('/') {
            // Programs on Windows also take `-delete`.
            let is_it = |argument: &&String| {
                let name = argument.strip_prefix(['/', '-']);
                name.is_some_and(|name| fits(name, option))
            };
            culprit.push(arguments.iter().find(is_it)?);
        } else {
            let at = rest.iter().position(|word| fits(word, token))?;
            if at > 0 && !skips {
                return None;
            }
            culprit.push(rest[at]);
            rest = &rest[at + 1..];
        }
    }
    Some(culprit.join(" "))
}

fn force_push(words: &[&str], arguments: &[String]) -> Option<(String, &'static str)> {
    let ["push", targets @ ..] = words else {
        return None;
    };
    let at = arguments.iter().position(|argument| argument == "push")?;
    let options = &arguments[at + 1..];
    if find_option(options, "-n").is_some() {
        return None;
    }
    const DELETES: &str = "deletes branches or tags on the server";
    for (option, does) in [
        ("--force", OVERWRITES),
        ("--force-with-lease", OVERWRITES),
        ("-f", OVERWRITES),
        ("--mirror", OVERWRITES),
        ("--delete", DELETES),
        ("-d", DELETES),
        ("--prune", DELETES),
    ] {
        if let Some(option) = find_option(options, option) {
            let option = option.split('=').next().unwrap_or_default();
            return Some((format!("push {option}"), does));
        }
    }
    // The first one is the server, and then come the branches.
    let mut branches = targets.iter().skip(1);
    let branch = branches.find(|branch| branch.starts_with(['+', ':']) && branch.len() > 1)?;
    let does = if branch.starts_with('+') {
        OVERWRITES
    } else {
        DELETES
    };
    Some((format!("push {branch}"), does))
}

/// Whether an HTTP request deletes something.
fn sends_delete(arguments: &[String]) -> bool {
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        let lower = argument.to_lowercase();
        let method = match &*lower {
            "-x" | "--request" | "--method" | "-method" | "-custommethod" => {
                arguments.next().map(|method| method.to_lowercase())
            }
            _ => ["--request=", "--method=", "-method:"]
                .iter()
                .find_map(|start| lower.strip_prefix(start))
                .map(Into::into),
        };
        // `http DELETE example.com` and `curl -sXDELETE example.com`
        if method.as_deref() == Some("delete")
            || argument == "DELETE"
            || is_option(argument) && argument.ends_with("XDELETE")
        {
            return true;
        }
    }
    false
}

/// The places in a text in SQL that delete something, and what they say.
fn dropped<'a>(words: &'a [&'a str]) -> impl Iterator<Item = (usize, &'a [&'a str])> {
    words.windows(2).enumerate().filter(|(_, pair)| {
        matches!(
            **pair,
            ["drop", "database" | "schema" | "table" | "owned" | "column"]
                | ["truncate", _]
                | ["delete", "from"]
        )
    })
}

/// Returns what a text in SQL deletes, if it does.
pub fn drops_rows(text: &str) -> Option<String> {
    let text = text.to_lowercase();
    let words: Vec<&str> = text.split_whitespace().collect();
    dropped(&words).next().map(|(_, pair)| pair.join(" "))
}

/// Whether a program deletes a whole database, or anything in one that's on another computer.
/// Those for tests don't count.
fn drops_data(
    program: &str,
    words: &[&str],
    arguments: &[String],
    around: &Around,
) -> Option<String> {
    let is_for_tests = is_for_tests(arguments, around.variable);
    // `.\SQLEXPRESS`, `/var/run/postgresql`
    let is_other = |host: String| {
        let name = host.split([',', '\\', ':']).next().unwrap_or_default();
        !["", "."].contains(&name) && !is_this_computer(name) && !host.starts_with('/')
    };
    let mut addresses = arguments.iter().filter_map(|argument| host(argument));
    let from_outside = || {
        let mut names = ["PGHOST", "MYSQL_HOST"].iter();
        names.find_map(|name| (around.variable)(name))
    };
    let is_elsewhere = around.is_remote
        || addresses.any(|host| !is_this_computer(host))
        || value(arguments, &["-ServerInstance", "--host", "-S", "-h"])
            .or_else(from_outside)
            .is_some_and(is_other);
    // The commands may also come through the pipe.
    let texts = || arguments.iter().chain(around.input);
    match program {
        "dropdb" => words
            .first()
            .filter(|name| !says_test(name))
            .map(ToString::to_string),
        "mysqladmin" if words.contains(&"drop") => Some("drop".into()),
        "redis-cli" | "valkey-cli" if is_elsewhere => {
            let flush = words
                .iter()
                .find(|word| ["flushall", "flushdb"].contains(&&*word.to_lowercase()));
            flush.map(ToString::to_string)
        }
        "psql" | "mysql" | "mariadb" | "sqlcmd" | "invoke-sqlcmd" | "clickhouse-client" => {
            let text = texts()
                .map(|text| text.to_lowercase() + " ")
                .collect::<String>();
            let words: Vec<&str> = text.split_whitespace().collect();
            let drop = dropped(&words).find(|(at, pair)| match **pair {
                ["drop", "database" | "schema"] => {
                    is_elsewhere
                        || !is_for_tests
                            && !words[at + 2..].iter().take(3).any(|name| says_test(name))
                }
                _ => is_elsewhere,
            });
            drop.map(|(_, pair)| pair.join(" "))
        }
        "mongosh" | "mongo" if is_elsewhere => {
            let mut calls = ["dropDatabase(", "drop(", "deleteMany(", "remove("].iter();
            let call = calls.find(|call| texts().any(|text| text.contains(**call)))?;
            Some(call.trim_end_matches('(').into())
        }
        "mongorestore" if is_elsewhere => find_option(arguments, "--drop").map(Into::into),
        "pg_restore" if is_elsewhere => {
            let clean = find_option(arguments, "--clean").or_else(|| find_option(arguments, "-c"));
            clean.map(Into::into)
        }
        "wrangler" if find_option(arguments, "--remote").is_some() => {
            texts().find_map(|text| drops_rows(text))
        }
        // They're always somewhere else.
        "bq" | "snowsql" => texts().find_map(|text| drops_rows(text)),
        _ => None,
    }
}
