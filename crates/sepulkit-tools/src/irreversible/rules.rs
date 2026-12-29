//! Programs that can do something that can't be undone.
//!
//! A pattern lists what has to follow the program: words in this order, and options anywhere.
//! `x*` stands for any word that starts like this, `*x` for one that ends like this, `...` for any
//! number of words, and `!x` for an option or a word that must not be there. Alternatives have `|`
//! in between. `@x` in front of the pattern stands for a script with that name.

use super::{
    files::value,
    programs::{find_option, is_option},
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

const DATABASE: &str = "deletes everything in the database";
const OVERWRITES: &str = "can remove commits from the server";
const COMMITS: &str = "deletes commits that nothing else leads to";
const CLOUD: &str = "changes things in the cloud without asking again";
const AGENTS: &str = "stops what all agents are doing";

// What only the user should do with Sepulkit itself. `sepulkit` refuses it when an agent calls, but it only
// knows that from a variable.
const RIGHTS: &str = "lets agents do more without asking";
const ACCOUNT: &str = "changes the account that all agents use";
const SESSIONS: &str = "deletes sessions with everything in them";
const DEVICES: &str = "changes which other devices can use the agents";

const GROUPS: &[Group] = &[
    Group {
        does: "publishes something, and that can't be taken back",
        is_remote: true,
        is_guess: false,
        rules: &[
            ("npm pnpm bun", "publish"),
            ("yarn", "publish | ... npm publish"),
            ("lerna changeset changesets jsr deno", "publish"),
            (
                "nx",
                "release publish | release !--skip-publish !version !changelog !plan !plan:check",
            ),
            ("semantic-release release-it np", ""),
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
            ("skopeo", "copy * docker://*"),
            ("docker-compose podman-compose", "push"),
            ("crane regctl oras helm", "push"),
            (
                "mvn mvnw",
                "... deploy | ... deploy:* | ... release:perform",
            ),
            (
                "gradle gradlew",
                "... publish | ... *:publish | ... publishAll*",
            ),
            (
                "gradle gradlew",
                "... publishPlugin* | ... publishToSonatype | ... publish*MavenCentral* \
                 | ... *publish*Bundle | ... *publish*Apk | ... *promoteArtifact",
            ),
            ("sbt", "... publish | ... publishSigned | ... +publish*"),
            ("xcrun altool", "--upload-app | --upload-package"),
            ("vsce ovsx", "publish"),
            ("pod", "trunk push"),
            ("dart flutter", "pub publish"),
            ("mix", "hex.publish"),
            ("stack cabal luarocks conan anaconda", "upload"),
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
            ("make just task rake", "... publish*"),
            ("mise", "run publish* | run release"),
            ("turbo nx lerna", "run publish* | run release*"),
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
            ("cdktf swa", "deploy"),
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
            ("clasp", "push | deploy"),
            ("gh-pages surge", ""),
        ],
    },
    Group {
        does: "sounds like it puts something online",
        is_remote: true,
        is_guess: true,
        rules: &[
            ("npm pnpm yarn bun", "run deploy*"),
            ("pnpm yarn bun", "deploy:*"),
            ("make just task rake", "... deploy*"),
            ("mise", "run deploy*"),
            ("turbo nx lerna", "run deploy* | run *:deploy | deploy"),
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
                "repo delete | project delete | release delete | issue delete",
            ),
            ("hub", "delete"),
            ("npm pnpm vsce ovsx", "unpublish"),
            ("yarn", "npm unpublish"),
            ("cargo gem", "yank"),
            ("dotnet", "nuget delete"),
            ("nuget skopeo crane", "delete"),
            ("hf huggingface-cli", "repo delete | repo-files delete"),
            (
                "az gcloud ibmcloud oci doctl hcloud scw linode-cli",
                "... delete | ... purge",
            ),
            ("az", "... delete-*"),
            ("doctl hcloud scw", "... destroy"),
            ("aws", "s3 rb | s3 rm | s3 sync --delete"),
            (
                "aws",
                "* delete-* | * terminate-* | * purge-* | * deregister-* | * destroy-*",
            ),
            ("aws", "* batch-delete-* | kms schedule-key-deletion"),
            ("gsutil", "rm | rb | rsync -d"),
            (
                "gcloud",
                "storage rm | storage rsync --delete-unmatched-destination-objects",
            ),
            ("bq", "rm"),
            ("azcopy", "remove | rm | sync --delete-destination=true"),
            ("rclone", "delete | purge | deletefile | sync"),
            ("docker", "stack rm | service rm"),
            ("s3cmd mc s5cmd", "rm | rb | del"),
            ("argocd", "... delete"),
            ("flux", "delete | uninstall"),
            ("helmfile", "destroy | delete"),
            ("eb", "terminate"),
            ("cf", "delete | delete-*"),
            ("dokku", "*:destroy"),
            (
                "vault",
                "delete | kv delete | kv destroy | kv metadata delete | secrets disable \
                 | auth disable",
            ),
            ("azd", "down"),
            ("kubectl oc", "delete"),
            ("helm", "uninstall | delete | del | un"),
            ("eksctl kops", "delete"),
            (
                "terraform tofu terragrunt",
                "... destroy | ... apply -destroy",
            ),
            ("pulumi", "destroy | stack rm | down"),
            ("cdk", "destroy"),
            ("sam amplify", "delete"),
            ("serverless sls sst", "remove"),
            (
                "copilot",
                "app delete | svc delete | env delete | job delete",
            ),
            ("fly flyctl", "... destroy | ... delete"),
            ("heroku", "*:destroy | *:reset | *:remove | *:delete"),
            ("vercel", "remove | rm | ... rm"),
            ("netlify", "*:delete"),
            ("firebase", "*:delete | *:destroy | *:remove"),
            ("wrangler", "... delete"),
            ("railway", "down | ... delete"),
            ("supabase", "... delete | db reset --linked"),
            ("cloudflared", "tunnel delete"),
            ("databricks snow", "... delete | ... drop"),
            ("turso", "db destroy | group destroy"),
            ("pscale neonctl neon op bw", "... delete"),
            ("remove-githubrepository remove-sqldatabase", ""),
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
            ("sequelize sequelize-cli", "db:drop"),
            ("typeorm", "schema:drop"),
            ("dotnet", "ef database drop"),
            ("mix", "ecto.drop | ecto.reset"),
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
                "mkfs* mke2fs wipefs diskpart blkdiscard sgdisk lvremove vgremove pvremove",
                "",
            ),
            ("zfs zpool", "destroy"),
            ("btrfs", "subvolume delete"),
            ("cryptsetup", "luksFormat | luksErase | erase"),
            ("nvme", "format | sanitize"),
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
            ("podman", "system reset"),
            ("colima", "delete"),
            ("multipass", "delete --purge | purge"),
            ("vagrant", "destroy"),
            ("virsh", "undefine | vol-delete | snapshot-delete"),
            ("bcdedit", "/delete"),
            ("cmdkey", "/delete:*"),
            ("wevtutil", "cl | clear-log"),
            ("wmic", "... delete"),
            (
                "remove-virtualdisk remove-storagepool remove-vmsnapshot remove-vhd clear-eventlog",
                "",
            ),
            ("remove-ciminstance remove-wmiobject", ""),
            ("fdisk sfdisk sgdisk parted", "!-l !-p !--list !print"),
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
    Group {
        does: "replaces everything that this computer does at certain times",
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
            ("reboot poweroff halt restart-computer stop-computer", ""),
            ("systemctl", "reboot | poweroff | halt"),
        ],
    },
    Group {
        does: RIGHTS,
        is_remote: false,
        is_guess: false,
        rules: &[
            // Another folder may be one that the user trusts.
            ("sepulkit", "trust | approve | allow | move"),
            // For its own ones, an agent has the tool `ext`, which asks about privileges.
            (
                "sepulkit",
                "extension add | extension on | extension run | extension secret | extensions add \
                 | extensions on | extensions run | extensions secret",
            ),
            (
                "sepulkit",
                "new --yes | new -y | prompt --yes | prompt -y | wait --yes | wait -y",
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
        does: DEVICES,
        is_remote: false,
        is_guess: false,
        rules: &[
            ("sepulkit", "pair | devices revoke | devices rights"),
            ("sepulkit", "devices rename | devices forget"),
        ],
    },
    Group {
        does: SESSIONS,
        is_remote: false,
        is_guess: false,
        rules: &[("sepulkit", "delete | rm")],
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
        rules: &[("send-mailmessage", ""), ("git", "send-email")],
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
    ("sepulkit", "--on"),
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
         --env-file --project-directory",
    ),
    (
        "terraform tofu terragrunt",
        "-chdir -var -var-file -target -replace -state -state-out -backup -lock-timeout \
         -parallelism",
    ),
    ("rsync", RSYNC_VALUES),
    (
        "curl",
        "-X -H -d -b -c -o -u -A -e -F -T -m -w --request --header --data --data-raw \
         --data-binary --json --cookie --cookie-jar --output --user --user-agent --form \
         --max-time --write-out --upload-file",
    ),
    (
        "kubectl oc",
        "-n --namespace --context --kubeconfig --cluster --user --token -s --server",
    ),
    ("helm", "-n --namespace --kube-context --kubeconfig"),
    (
        "aws",
        "--profile --region --endpoint-url --output --ca-bundle",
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

pub const RSYNC_VALUES: &str = "-e -f -M --rsh --exclude --include --filter --exclude-from \
     --include-from --files-from --log-file --partial-dir --backup-dir --max-delete --bwlimit";

/// What a program meets when it starts.
pub struct Around<'a> {
    /// The environment variables.
    pub variable: &'a dyn Fn(&str) -> Option<String>,
    /// What comes through the pipe.
    pub input: &'a [String],
    /// Whether it runs on another computer. There, that one is `localhost`.
    pub is_remote: bool,
}

/// Returns what a program does that can't be undone, and the part of its arguments that says so.
pub fn look_up(
    program: &str,
    arguments: &[String],
    around: &Around,
) -> Option<(String, &'static str)> {
    let words = words(program, arguments);
    let without_values = without_values(&words, arguments);
    let is_harmless = !around.is_remote && concerns_only_this_computer(program, arguments);
    for group in GROUPS {
        if group.is_remote && is_harmless {
            continue;
        }
        for (programs, patterns) in group.rules {
            let is_it = |name: &str| match name.strip_prefix('@') {
                Some(name) => is_script(program, name),
                None => fits(program, name),
            };
            if !programs.split(' ').any(is_it) {
                continue;
            }
            for pattern in patterns.split('|') {
                if let Some(culprit) = matches(pattern, &words, arguments)
                    .or_else(|| matches(pattern, without_values?, arguments))
                    && !(group.is_guess && (is_for_practice(&culprit) || is_for_practice(program)))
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
            let is_reference = |argument: &String| argument.contains("git/refs");
            if words.first() == Some(&"api")
                && arguments.iter().any(is_reference)
                && arguments
                    .iter()
                    .any(|argument| argument.ends_with("force=true"))
            {
                return Some(("api".into(), OVERWRITES));
            }
            let is_mutation = |argument: &String| {
                let argument = argument.to_lowercase();
                argument.contains("mutation") && argument.contains("delete")
            };
            let deletes = words.first() == Some(&"api")
                && (sends_delete(arguments) || arguments.iter().any(is_mutation));
            deletes.then(|| ("api".into(), "deletes something on a server"))
        }
        "curl" | "wget" | "http" | "https" | "xh" | "invoke-restmethod" | "invoke-webrequest" => {
            // Without an address, nobody knows where it goes.
            let has_name = |word: &str| word.split('/').next().unwrap_or_default().contains('.');
            let mut addresses = arguments.iter().filter_map(|argument| host(argument));
            let is_known = around.is_remote
                || addresses.any(has_name)
                || words.iter().any(|word| has_name(word));
            let deletes = is_known && !is_harmless && sends_delete(arguments);
            deletes.then(|| ("DELETE".into(), "deletes something on a server"))
        }
        "rsync" => {
            // The destination is the last one: `user@host:folder`.
            let is_server = words.last().is_some_and(|to| {
                to.split_once(':')
                    .is_some_and(|(host, _)| host.len() > 1 && !host.contains('/'))
            });
            let option = arguments
                .iter()
                .find(|argument| argument.starts_with("--del"));
            let option = option.filter(|_| is_server && !is_harmless)?;
            Some((option.clone(), "deletes what's only on the server"))
        }
        "sepulkit" if words.first().is_none_or(|word| *word == "open") => decision(around.input),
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

/// Finds what only the user should decide in the lines that a conversation with an agent gets.
fn decision(said: &[String]) -> Option<(String, &'static str)> {
    const DECISIONS: [(&str, &str); 7] = [
        ("y", RIGHTS),
        ("yes", RIGHTS),
        ("/trust", RIGHTS),
        ("/move", RIGHTS),
        ("/sign-in", ACCOUNT),
        ("/sign-out", ACCOUNT),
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

/// Whether it only says what it would do.
pub fn is_only_a_test(program: &str, arguments: &[String]) -> bool {
    let has = |short: &str| {
        arguments.iter().any(|argument| {
            let letters = argument.strip_prefix('-').unwrap_or_default();
            !letters.starts_with('-') && letters.contains(short)
        })
    };
    let is_shorthand = match program {
        "rsync" | "make" => has("n"),
        "robocopy" => arguments.iter().any(|it| it.eq_ignore_ascii_case("/l")),
        _ => false,
    };
    is_shorthand
        || arguments.iter().any(|argument| {
            let argument = argument.to_lowercase();
            match argument.split_once(['=', ':']) {
                Some(("--dry-run", value)) => !["false", "none", "0"].contains(&value),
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
                ]
                .contains(&&*argument),
            }
        })
}

/// Whether a server on this computer is meant.
pub fn concerns_only_this_computer(program: &str, arguments: &[String]) -> bool {
    const CLUSTERS: [&str; 4] = ["docker-desktop", "minikube", "rancher-desktop", "orbstack"];
    let is_kubernetes = ["kubectl", "oc", "helm"].contains(&program);
    let is_local_cluster = |name: &str| {
        CLUSTERS.contains(&name) || name.starts_with("kind-") || name.starts_with("k3d-")
    };
    // Those with a space in them are texts.
    let mut arguments = arguments.iter().filter(|argument| !argument.contains(' '));
    arguments.any(|argument| match host(argument) {
        Some(host) => is_this_computer(host),
        None => argument
            .split(['/', ':', '@', '=', ',', '\\'])
            .any(|part| is_this_computer(part) || is_kubernetes && is_local_cluster(part)),
    })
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

fn is_this_computer(name: &str) -> bool {
    let name = name.to_lowercase();
    [
        "localhost",
        "127.0.0.1",
        "0.0.0.0",
        "::1",
        "(localdb)",
        "(local)",
    ]
    .contains(&&*name)
        || name.ends_with(".localhost")
}

fn is_for_practice(name: &str) -> bool {
    let mut parts = name.split([' ', ':', '-', '_', '.']);
    parts.any(|part| ["local", "dry", "test", "check", "preview"].contains(&part))
}

/// Whether the database is only there for tests: `RAILS_ENV=test`, `--env=testing`, `-d app_test`.
fn is_for_tests(arguments: &[String], variable: &dyn Fn(&str) -> Option<String>) -> bool {
    const NAMES: [&str; 8] = [
        "RAILS_ENV",
        "RACK_ENV",
        "MIX_ENV",
        "NODE_ENV",
        "APP_ENV",
        "DJANGO_SETTINGS_MODULE",
        "DATABASE_URL",
        "PGDATABASE",
    ];
    // Of a path or an address, only the end is a name.
    let is_name = |text: &str| says_test(text.rsplit(['/', '\\']).next().unwrap_or_default());
    let mut arguments = arguments.iter().filter(|argument| !argument.contains(' '));
    arguments.any(|argument| is_name(argument))
        || NAMES
            .iter()
            .any(|name| variable(name).is_some_and(|value| is_name(&value)))
}

/// `app_test`, `testing` or `test1`, but not `latest`.
fn says_test(text: &str) -> bool {
    let lower = text.to_lowercase();
    let mut parts = lower.split(|char: char| !char.is_alphanumeric());
    parts.any(|part| part.starts_with("test") || ["tmp", "temp"].contains(&part))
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
    let mut words = Vec::new();
    let mut arguments = arguments.iter().peekable();
    while let Some(argument) = arguments.next() {
        if values.split_whitespace().any(|option| option == argument) {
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
fn without_values<'a>(words: &'a [&'a str], arguments: &[String]) -> Option<&'a [&'a str]> {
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
            culprit.push(find_option(arguments, token)?);
        } else if token.starts_with('/') {
            let mut arguments = arguments.iter();
            culprit.push(arguments.find(|argument| fits(argument, token))?);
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
        "redis-cli" if is_elsewhere => {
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
        _ => None,
    }
}
