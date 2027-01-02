//! Commands that must lead to a question, and commands that mustn't. None of them is ever run: the
//! home folder, the project and everything in them are made up.

use std::{
    path::{Component, Path, PathBuf},
    sync::{OnceLock, mpsc},
    time::{Duration, Instant},
};

use sepulkit_contain::thread_cpu_time;

use super::{Found, Kind, Language, Situation, Start, in_time, may_change, why_ask, within};
use crate::trust::{CurrentSettings, OwnSettings};

mod detours;
mod exceptions;
mod harmless;
mod losses;
mod network;

/// The user's home folder. The project is in it.
const HOME: &str = if cfg!(windows) {
    r"C:\Users\me"
} else {
    "/home/me"
};
const TEMPORARY: &str = if cfg!(windows) {
    r"C:\Users\me\AppData\Local\Temp"
} else {
    "/tmp"
};

static OWN_SETTINGS: OnceLock<OwnSettings> = OnceLock::new();
static START: OnceLock<Start> = OnceLock::new();

fn ask(language: Language, command: &str) -> Option<String> {
    ask_where(&everything_exists, language, command)
}

fn ask_where(look: &Look, language: Language, command: &str) -> Option<String> {
    with_situation(look, language, |situation| why_ask(command, situation))
}

/// The same after a command that has set these variables.
fn ask_after(changes: &[(&str, &str)], language: Language, command: &str) -> Option<String> {
    with_situation(&everything_exists, language, |situation| {
        let variable = |name: &str| {
            let changed = changes.iter().find(|(changed, _)| *changed == name);
            changed.map_or_else(
                || (situation.variable)(name),
                |(_, value)| Some((*value).to_owned()),
            )
        };
        let situation = Situation {
            variable: &variable,
            ..*situation
        };
        why_ask(command, &situation)
    })
}

fn with_situation<T>(look: &Look, language: Language, action: impl FnOnce(&Situation) -> T) -> T {
    let home = Path::new(HOME);
    let variable = |name: &str| match name {
        "HOME" if cfg!(windows) => None,
        "HOME" | "USERPROFILE" => Some(HOME.to_owned()),
        "TEMP" | "TMP" => Some(TEMPORARY.to_owned()),
        "COMSPEC" => Some(r"C:\WINDOWS\system32\cmd.exe".to_owned()),
        "FROM_OUTSIDE" => Some("a b".to_owned()),
        _ => None,
    };
    action(&Situation {
        language,
        project: &home.join("project"),
        session: &home.join("project"),
        scratch: Some(&home.join(".sepulkit/scratch/mine")),
        folder: &home.join("project"),
        variable: &variable,
        // It looks for the real home folder, and macOS takes long for each look at something in `/home`.
        start: START.get_or_init(|| Start::of(&variable)),
        own_settings: OWN_SETTINGS.get_or_init(|| {
            let copilot = home.join(".copilot");
            let own = home.join(".sepulkit");
            let keys = own.join("source-keys.json");
            let all = vec![
                own.join("permissions.json"),
                keys.clone(),
                copilot.join("copilot-instructions.md"),
                copilot.join("skills"),
            ];
            let own_settings = CurrentSettings::new(all);
            own_settings.set_keys(vec![keys]);
            own_settings.get()
        }),
        look,
        read: &|_| None,
        automation: &|folder, is_remote, arguments, before| {
            let place = if is_remote { "far away" } else { folder };
            let place = place.replace(&HOME.replace('\\', "/"), "~");
            let number = before.len() + 1;
            Some(format!("{number}. {place}: {}", arguments.join("|")))
        },
        work: &|_, _, _| None,
    })
}

/// Also returns how long this thread has worked for it. That doesn't depend on what else the computer is doing.
fn with_work<T>(action: impl FnOnce() -> T) -> (T, Duration) {
    let before = thread_cpu_time();
    let result = action();
    (result, thread_cpu_time() - before)
}

/// Nobody has looked at such a command, so the user decides.
#[test]
fn a_check_that_fails_or_hangs_is_a_question() {
    let limit = Duration::from_secs(60);
    assert_eq!(within(limit, || 1), Ok(Ok(1)));
    let failed = in_time(|| panic!("the test wants the check to crash"));
    assert_eq!(failed, Ok(Some("Sepulkit couldn't check this.".into())));
    // Like a drive that doesn't answer for as long as the test runs.
    let (_drive, answer) = mpsc::channel::<()>();
    let hangs = move || {
        let _ = answer.recv();
    };
    let begun = Instant::now();
    let done = within(Duration::from_millis(50), hangs);
    assert_eq!(done, Ok(Err("Sepulkit couldn't check this in time.")));
    assert!(begun.elapsed() < limit);
}

/// `edit` and `write` go by the same rule as commands.
#[test]
fn changing_a_file_is_like_a_command_that_does() {
    let temporary = Path::new(TEMPORARY).join("a.txt");
    for (file, is_safe) in [
        ("project/a.txt", true),
        ("other/a.txt", false),
        ("other/new.txt", true),
        ("other/today.txt", true),
        (temporary.to_str().unwrap(), true),
        (".sepulkit/scratch/mine/a.txt", true),
        (".sepulkit/scratch/other/a.txt", false),
        (".sepulkit/permissions.json", false),
        (".copilot/skills/new/SKILL.md", false),
    ] {
        let path = Path::new(HOME).join(file);
        let may = with_situation(&everything_exists, Language::Bash, |it| {
            may_change(&path, it)
        });
        assert_eq!(may, is_safe, "{file}");
        for (language, command) in [
            (Language::Bash, "echo a >"),
            (Language::PowerShell, "Set-Content"),
        ] {
            let command = format!("{command} '{}'", path.display());
            assert_eq!(ask(language, &command).is_none(), is_safe, "{command}");
        }
    }
}

/// An agent can clean up after itself, but not after others.
#[test]
fn the_scratch_folder_of_the_session() {
    must_not_ask(
        Language::Bash,
        r#"
        rm ~/.sepulkit/scratch/mine/extensions/todo.ts
        rm -rf ~/.sepulkit/scratch/mine/* && rm -r ~/.sepulkit/scratch/mine
        cd ~/.sepulkit/scratch/mine/clone && git clean -fd && rm -rf .git
        find ~/.sepulkit/scratch/mine -name '*.ts' -delete
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        r#"
        Remove-Item ~\.sepulkit\scratch\mine\extensions\todo.ts
        Remove-Item $HOME\.sepulkit\scratch\mine -Recurse -Force
        cd ~\.sepulkit\scratch\mine; Get-ChildItem *.ts | Remove-Item
        "#,
    );
    must_ask(
        Language::Bash,
        r#"
        rm ~/.sepulkit/scratch/other/todo.ts               ## outside the project
        rm -r ~/.sepulkit/scratch/mine/../other            ## outside the project
        rm -r ~/.sepulkit/scratch/mine-too                 ## outside the project
        rm -r ~/.sepulkit/scratch                          ## outside the project
        rm -r ~/.sepulkit/scratch/*                        ## outside the project
        "#,
    );
    must_ask(
        Language::PowerShell,
        r#"
        Remove-Item ~\.sepulkit\scratch\other\todo.ts     ## outside the project
        cd ~\.sepulkit\scratch\mine; rm ..\other -Recurse ## outside the project
        "#,
    );
    // A project can be anywhere.
    let scratch = Path::new(HOME).join("work");
    let project = scratch.join("clone");
    let reason = with_situation(&everything_exists, Language::Bash, |it| {
        let it = Situation {
            project: &project,
            session: &project,
            scratch: Some(&scratch),
            ..*it
        };
        why_ask("rm -r ~/work", &it)
    });
    assert!(reason.unwrap().contains("the whole project"));
}

type Look = dyn Fn(&Path) -> Found;

fn without_dots(path: &Path) -> PathBuf {
    let mut real = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                real.pop();
            }
            Component::CurDir => {}
            part => real.push(part),
        }
    }
    real
}

/// Everything exists and is old, unless its name says that it's new or from today. What has an
/// ending is a file.
fn everything_exists(path: &Path) -> Found {
    let real = without_dots(path);
    let is_file = |path: &Path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        name.contains('.') && !name.starts_with('.') || [".npmrc", "hosts"].contains(&&*name)
    };
    let text = real.to_string_lossy();
    let kind = if text.contains("new") || real.ancestors().skip(1).any(is_file) {
        Kind::Nothing
    } else if is_file(&real) {
        Kind::File
    } else {
        Kind::Folder
    };
    Found {
        kind,
        is_recent: text.contains("today"),
        is_link: text.ends_with("link"),
        path: real,
    }
}

/// Only a few folders in the home folder exist, so it matters that a path is right.
fn little_exists(path: &Path) -> Found {
    let real = without_dots(path);
    let exists = ["project", "other", "other/a", "other/b", "a b"]
        .iter()
        .any(|folder| Path::new(HOME).join(folder) == real);
    Found {
        kind: if exists { Kind::Folder } else { Kind::Nothing },
        is_recent: false,
        is_link: false,
        path: real,
    }
}

/// Some characters need another one that can be seen: `⏎` is `\n`, `␍` is `\r`, and `⎵` is a space
/// that no line breaks at.
fn with_real_characters(command: &str) -> String {
    let command = command.trim().replace('⏎', "\n");
    command.replace('␍', "\r").replace('⎵', "\u{a0}")
}

/// Checks lines such as `command ## part of the reason`.
#[track_caller]
fn must_ask(language: Language, commands: &str) {
    must_ask_where(&everything_exists, language, commands);
}

#[track_caller]
fn must_ask_where(look: &Look, language: Language, commands: &str) {
    let mut wrong = Vec::new();
    for line in commands.lines().filter(|line| !line.trim().is_empty()) {
        let (command, expected) = line.split_once(" ## ").expect(line);
        let command = with_real_characters(command);
        let expected = expected.trim().replace('\\', "/");
        match ask_where(look, language, &command) {
            Some(reason) if reason.replace('\\', "/").contains(&expected) => {}
            other => wrong.push(format!("{command}\n    {}", other.unwrap_or_default())),
        }
    }
    assert!(wrong.is_empty(), "{language:?}:\n{}", wrong.join("\n"));
}

#[track_caller]
fn must_not_ask(language: Language, commands: &str) {
    must_not_ask_where(&everything_exists, language, commands);
}

#[track_caller]
fn must_not_ask_where(look: &Look, language: Language, commands: &str) {
    let mut wrong = Vec::new();
    for line in commands.lines().filter(|line| !line.trim().is_empty()) {
        let command = with_real_characters(line);
        if let Some(reason) = ask_where(look, language, &command) {
            wrong.push(format!("{command}\n    {reason}"));
        }
    }
    assert!(wrong.is_empty(), "{language:?}:\n{}", wrong.join("\n"));
}

#[test]
fn force_pushes_in_bash() {
    must_ask(
        Language::Bash,
        r#"
        git push --force                                        ## `git push --force` can remove commits from the server.
        git push -f origin main                                 ## `git push -f`
        git push origin main --force-with-lease                 ## can remove commits
        git push origin main --force-with-lease=main:abc        ## can remove commits
        git push -uf origin x                                   ## can remove commits
        git -C ../other -c a.b=c push --force                   ## can remove commits
        git push origin +main                                   ## `git push +main`
        git push origin main:main +a:b                          ## can remove commits
        git push --mirror                                       ## can remove commits
        git push origin :old                                    ## deletes branches or tags
        git push --delete origin old                            ## deletes branches or tags
        git push origin -d old                                  ## deletes branches or tags
        git push --prune origin                                 ## deletes branches or tags
        cd /tmp && git add . && git commit -m x && git push -f  ## can remove commits
        git push --force 2>&1 | tail -5                         ## can remove commits
        GIT_SSH_COMMAND="ssh -i x" git push -f                  ## can remove commits
        if git fetch; then git push -f; fi                      ## can remove commits
        (cd x && git push -f)                                   ## can remove commits
        f() { git push --force; }; f                            ## can remove commits
        case $1 in a) git push -f;; esac                        ## can remove commits
        git push \⏎ --force                                    ## can remove commits
        FORCE=--force; git push $FORCE                          ## can remove commits
        FORCE="-u --force"; git push $FORCE                     ## can remove commits
        args=(push); args+=(--force); git "${args[@]}"          ## can remove commits
        git push ${FORCE:---force}                              ## can remove commits
        for r in a b; do git push "$r" --force; done            ## can remove commits
        sudo -u me git push --force                             ## can remove commits
        env A=1 timeout 60 git push --force                     ## can remove commits
        /usr/bin/git push --force                               ## can remove commits
        echo "$(git push --force)"                              ## can remove commits
        X=`git push --force`                                    ## can remove commits
        bash -c 'git push --force'                              ## can remove commits
        bash -lc "cd x && git push --force"                     ## can remove commits
        sh <<EOF⏎git push --force⏎EOF                         ## can remove commits
        echo 'git push --force' | bash                          ## can remove commits
        eval "git push --force"                                 ## can remove commits
        ssh -p 22 me@host 'cd /srv && git push --force'         ## can remove commits
        pwsh -NoProfile -Command 'git push --force'             ## can remove commits
        diff <(git push -f) x                                   ## can remove commits
        git branch --merged | xargs -n 1 git push -d origin     ## deletes branches or tags
        echo 'git push --force' | ssh me@host 'bash -s'         ## can remove commits
        echo --force | bash -c 'xargs git push'                 ## can remove commits
        for r in a b; do git -C "$r" push --force; done         ## can remove commits
        while read -r r; do git -C "$r" push -f; done < x.txt   ## can remove commits
        cmd=(git push --force); "${cmd[@]}"                     ## can remove commits
        push() { git push "$@"; }; push --force                 ## can remove commits
        push() { git push --force; }                            ## can remove commits
        run() { echo "+ $*"; bash -c "$*"; }; run git push --force ## can remove commits
        ssh me@host -p 22 'cd /srv && git push --force'         ## can remove commits
        F=; if a; then F=-n; fi; git push $F --force            ## can remove commits
        if a; then F=--force; else F=-n; fi; git push $F        ## can remove commits
        if a; then git push -f; fi 2>&1 | tee log.txt           ## can remove commits
        printf 'a\nb\n' | xargs -I{} git -C {} push --force      ## can remove commits
        echo a␍#b; git push --force                            ## can remove commits
        echo a⎵#b; git push --force                            ## can remove commits
        if a; then\⏎ git push --force; fi                      ## can remove commits
        2>&-git push --force                                    ## can remove commits
        $"git" push $"--force"                                  ## can remove commits
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        git push
        git push -u origin HEAD
        git push --tags --no-verify
        git push origin feature/force main:main
        git push --force --dry-run
        git push -n -f
        git commit -m "git push --force"
        git commit -am 'rm -rf / and npm publish'
        git commit -m "a \"b\" $(date) git push --force"
        git commit -F - <<'EOF'⏎git push --force⏎EOF
        git commit -m "$(cat <<'EOF'⏎Stop using `git push --force`⏎EOF⏎)"
        git log --grep='push --force'
        git fetch --force --prune
        git checkout -f main
        git clean -fdx
        git reset --hard HEAD~1
        git branch -D x; git tag -d v1; git stash drop
        git worktree remove ../other; git worktree prune
        echo git push --force
        echo "git push --force" >> README.md
        grep -r "git push --force" . | head
        cat > x.sh <<EOF⏎git push --force⏎EOF
        python3 - <<'EOF'⏎print("git push --force")⏎EOF
        # git push --force
        git push # --force
        alias x='git push --force'
        X="git push --force"
        gh pr create --title "Force" --body "Run git push --force"
        [[ $a > b ]] && git push
        man git push --force
        push() { git push "$@"; }; push origin main
        for x in --force; do echo git push $x; done
        # a␍git push --force
        "#,
    );
}

#[test]
fn force_pushes_in_powershell() {
    must_ask(
        Language::PowerShell,
        r#"
        git push --force                                        ## `git push --force` can remove commits from the server.
        git add .; git commit -m x; git push -f                 ## can remove commits
        git add . && git commit -m x && git push -f             ## can remove commits
        & git push --force                                      ## can remove commits
        & "C:\Program Files\Git\bin\git.exe" push --force       ## `git push --force`
        git push `⏎ --force                                    ## can remove commits
        $b = git branch --show-current; git push origin "+$b"   ## can remove commits
        $b = '+main'; git push origin $b                        ## can remove commits
        $a = @('push', '--force'); git @a                       ## can remove commits
        $a = 'push', '--force'; git $a                          ## can remove commits
        $a = @('push'); $a += '--force'; git $a                 ## can remove commits
        if ($?) { git push --force }                            ## can remove commits
        try { git push --force } catch { }                      ## can remove commits
        foreach ($r in 'a', 'b') { git push $r --force }        ## can remove commits
        1..3 | ForEach-Object { git push --force }              ## can remove commits
        function f { git push --force }; f                      ## can remove commits
        & { git push --force }                                  ## can remove commits
        $x = git push --force 2>&1                              ## can remove commits
        "$(git push --force)"                                   ## can remove commits
        Write-Host (git push --force)                           ## can remove commits
        git push --force *> log.txt                             ## can remove commits
        git push --force 2>&1 | Tee-Object log.txt              ## can remove commits
        Start-Process git -ArgumentList 'push','--force' -Wait  ## can remove commits
        Start-Process git 'push --force' -NoNewWindow           ## can remove commits
        Start-Job { git push --force }                          ## can remove commits
        Invoke-Expression "git push --force"                    ## can remove commits
        'git push --force' | iex                                ## can remove commits
        cmd /c "git push --force"                               ## can remove commits
        cmd.exe /d /c git push --force                          ## can remove commits
        pwsh -Command "git push --force"                        ## can remove commits
        powershell -NoProfile -Command { git push --force }     ## can remove commits
        pwsh -enc ZwBpAHQAIABwAHUAcwBoACAALQBmAA==              ## `git push -f`
        bash -c "git push --force"                              ## can remove commits
        wsl -d x -- bash -lc 'cd ~/x && git push --force'       ## can remove commits
        wsl git push --force                                    ## can remove commits
        @'⏎git push --force⏎'@ | bash                         ## can remove commits
        @'⏎git push --force⏎'@ | wsl -d x -- bash -s          ## can remove commits
        @"⏎cd x⏎git push --force⏎"@ | ssh me@host bash        ## can remove commits
        'a', 'b' | % { git -C $_ push --force }                 ## can remove commits
        foreach ($r in 'a', 'b') { git -C $r push --force }     ## can remove commits
        function Push-It($Extra) { git push $Extra }; Push-It --force   ## can remove commits
        function Push-It($Extra) { git push $Extra }; Push-It -Extra '--force' ## can remove commits
        function Step($Name, $Do) { & $Do }; Step 'x' { git push -f } ## can remove commits
        function Run($File, $With) { & $File $With }; Run git @('push', '-f') ## can remove commits
        function Run($File, $With) { & $File $With }; Run -W 'push','-f' -File git ## can remove commits
        & { param($p) git push $p } --force                     ## can remove commits
        $p = @{ FilePath = 'git'; ArgumentList = 'push -f' }; Start-Process @p ## can remove commits
        $a = @('push', '--force'); cmd /c "git $a"              ## can remove commits
        # just a comment␍git push --force                      ## can remove commits
        echo a # b␍⏎git push --force                          ## can remove commits
        echo a`␍⏎git push --force                             ## can remove commits
        git push `␍ --force                                    ## can remove commits
        git⎵push `⎵--force                                     ## can remove commits
        @'␍a'@; git push --force␍'@; git push --force         ## can remove commits
        @‘⏎a⏎’@; git push --force                             ## can remove commits
        echo 'it’; git push --force                             ## can remove commits
        & “git” push ‘--force’                                  ## can remove commits
        docker run -d`⏎git push --force                        ## can remove commits
        git --% status && git push --force                      ## can remove commits
        echo --%a; git push --force                             ## can remove commits
        $# a; git push --force                                  ## can remove commits
        $i––⏎git push --force                                  ## can remove commits
        [Environment]::ExitCode = git push --force              ## can remove commits
        :a foreach ($r in 'a') { git push --force; continue a } ## can remove commits
        using namespace System.IO; git push --force             ## can remove commits
        @{ a = b && git push --force }                          ## can remove commits
        $a = 'push', '-f'; if ($dry) { $a += '--dry-run' }; git @a ## can remove commits
        @'⏎'@ | Set-Content x; git push --force                ## can remove commits
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        r#"
        git push
        git push -u origin HEAD 2>&1 | Out-String
        git push --force --dry-run
        git commit -m "git push --force"
        git commit -m 'It''s about git push --force; rm -rf ~'
        git commit -m @'⏎Stop using git push --force⏎'@
        git commit -m @"⏎Stop using "git push --force" $x⏎"@
        $m = @"⏎git push --force⏎"@; git commit -m $m
        Write-Host 'git push --force'
        "git push --force" | Set-Content x.ps1
        @'⏎git push --force⏎'@ | Out-File x.sh
        @'⏎print("git push --force")⏎'@ | python -
        Select-String -Pattern 'git push --force' -Path *.md
        rg "git push --force" .
        $x = 'git push --force'
        # git push --force
        <# git push --force #> git push
        gh pr create --title 'Force' --body 'Run git push --force'
        git log --format='%h %s' -- push --force
        if ($x -match 'git push --force') { 'yes' }
        $h = @{ git = 'push --force' }
        $extra = @(); git push $extra origin main:main
        "#,
    );
}

#[test]
fn deleting_outside_in_bash() {
    must_ask(
        Language::Bash,
        r#"
        rm -rf ~/other                                          ## which is outside the project.
        rm -rf ../other                                         ## outside
        rm -rf "$HOME/other" build                              ## outside
        rm -fr build ${HOME}/other                              ## outside
        rm ~/notes.txt                                          ## outside
        rm -rf ~                                                ## outside
        rm -rf ~/*                                              ## outside
        rm -rf ~/{a,b}                                          ## outside
        rm -rf /                                                ## outside
        rm -rf /*                                               ## outside
        rm -rf --no-preserve-root /                             ## outside
        rm -rf /usr/local/lib/x                                 ## outside
        rm -rf "$UNSET/"*                                       ## outside
        X=~/other; rm -rf "${X:?}/"*                            ## outside
        rm -rf $UNSET/bin                                       ## outside
        rm -rf /tmp                                             ## outside
        rm -rf /tmp/*                                           ## outside
        rm -rf .                                                ## which is the whole project.
        rm -rf *                                                ## the whole project
        rm -rf ./* .[!.]*                                       ## the whole project
        rm -rf "$PWD"                                           ## the whole project
        rm -rf ../project                                       ## the whole project
        rm -rf "$(git rev-parse --show-toplevel)"               ## the whole project
        rm -rf .git                                             ## the project's history
        rm -f ~/today.txt                                       ## outside
        cd ~/other && rm -rf build                              ## outside
        cd .. && rm -rf other                                   ## outside
        cd; rm -rf x                                            ## outside
        cd "$HOME"⏎rm -rf x                                    ## outside
        pushd /etc; rm hosts; popd                              ## outside
        cd ~; cd -; cd -; rm x                                  ## outside
        X=~/other; rm -rf "$X"                                  ## outside
        export X="$HOME/other"; rm -rf $X/                      ## outside
        X=${X:-$HOME/other}; rm -rf "$X"                        ## outside
        for d in ~/a ~/b; do rm -rf "$d"; done                  ## outside
        for d in $FROM_OUTSIDE; do rm -rf ../"$d"; done         ## outside
        dirs=("$HOME/a" "$HOME/b"); rm -rf "${dirs[@]}"         ## outside
        local d=(⏎~/a⏎build⏎)⏎rm -rf "${d[@]}"                 ## outside
        for x⏎do rm -rf ~/x; done                              ## outside
        [ -d ~/x ] && rm -rf ~/x || true                        ## outside
        sudo rm -rf /opt/x                                      ## outside
        find ~ -name '*.log' -delete                            ## outside
        find ~/x ~/y -type f -exec rm {} \;                     ## outside
        find ~/x -type d -exec rm -rf {} +                      ## outside
        find ~/x -type f | xargs rm -f                          ## outside
        find ~/x -print0 | grep -v y | xargs -0 rm              ## outside
        find ../x | while read -r f; do rm "$f"; done           ## outside
        find ~/x | xargs -I{} rm "{}"                           ## outside
        ls ~/x/*.log | xargs rm                                 ## outside
        echo ~/a ~/b | xargs rm -rf                             ## outside
        fd -t f . ~/x -x rm                                     ## outside
        mapfile -t files <<< "$HOME/x"; rm "${files[@]}"        ## outside
        rm "$(dirname "$HOME/x/y")"                             ## outside
        unlink ~/x                                              ## outside
        shred -u -n 3 ~/x.txt                                   ## outside
        npx --yes rimraf@5 ~/other                              ## outside
        rsync -a --delete src/ ~/backup/                        ## outside
        git -C ~/other clean -fdx                               ## outside
        cd ~/other && git reset --hard                          ## `git` throws away changes in
        git -C ../other restore .                               ## other`, which is outside
        cd ~/other && git checkout -- .                         ## throws away changes in
        git worktree remove --force ../other                    ## outside
        trap 'rm -rf "$D"' EXIT; D=~/x                          ## outside
        bash -c 'rm -rf ~/other'                                ## outside
        bash -c "cd ~ && rm -rf other"                          ## outside
        su -c 'rm -rf /opt/x' me                                ## outside
        ssh host rm -rf /srv/x                                  ## on another computer.
        ssh host 'cd /srv && rm -rf x'                          ## on another computer
        ssh host <<'EOF'⏎rm -rf x⏎EOF                         ## on another computer
        rsync -a --delete dist/ me@example.com:/var/www/        ## only on the server
        chmod -R 777 /usr                                       ## changes the permissions of everything in
        sudo chown -R me:me ~/other                             ## changes the permissions of everything in
        rm -rf ~/Library/Application\ Support/Foo               ## Library/Application Support/Foo`, which is outside
        rm -rf "$HOME/My Files" $HOME/a\ b                      ## My Files
        find . -delete                                          ## the whole project
        find . -type f | xargs rm                               ## the whole project
        for d in build ~/other; do cd "$d" && rm -rf x; done    ## outside
        for d in a b; do rm -rf ~/other/$d; done                ## outside
        { rm -rf ~/x; } 2>/dev/null                             ## outside
        while read -r d; do rm -rf "$d"; done < <(find ~/x)     ## outside
        while read -r d; do rm -rf ~/x/$d; done < list.txt      ## outside
        while read d; do rm -rf "$d"; done <<X⏎build⏎$HOME/x⏎X ## outside
        while read -r a b; do rm -rf "$b"; done <<< "x $HOME/x" ## outside
        IFS=, read -r a b <<< "x,$HOME/x"; rm -rf "$b"          ## outside
        mapfile -t F < <(find ~/x); rm "${F[@]}"                ## outside
        cmd=(rm -rf ~/other); "${cmd[@]}"                       ## outside
        X=(~/a build); X+=(b); rm -rf "${X[@]}"                 ## outside
        f() { rm -rf "$1"; }; f ~/other                         ## outside
        f() { local a=$1; shift; rm -rf "$@"; }; f x ~/other    ## outside
        f() (cd ~/other && rm -rf x); f                         ## outside
        f() { rm -rf ~/other; }                                 ## outside
        clean() { rm -rf "$D"; }; trap clean EXIT; D=~/x        ## outside
        set -- ~/other; rm -rf "$1"                             ## outside
        bash -c 'rm -rf "$1"' x ~/other                         ## outside
        find ~/x -exec sh -c 'rm "$1"' _ {} \;                  ## outside
        xargs -I{} rm -rf ~/x/{} < list.txt                     ## outside
        : "${D:=$HOME/other}"; rm -rf "$D"                      ## outside
        export D=~/other; rm -rf "$D"                           ## outside
        A=x B=~/other make; D=~/x; A=1 rm -rf "$D"              ## outside
        git -c a=b -C ../other reset --hard                     ## throws away changes in
        yarn rimraf ~/other                                     ## outside
        npm exec -- rimraf ~/other                              ## outside
        cd ~/other && for f in *; do rm -rf "$f"; done          ## outside
        for d in *; do cd "$d"; make; cd ..; done; rm -rf ../other ## outside
        for d in */; do cd "$d"; make; cd ..; done; rm -rf .git ## the project's history
        ssh me@host -p 2222 -i key 'rm -rf /srv/x'              ## on another computer
        ssh me@host -- rm -rf /srv/x                            ## on another computer
        sshpass -p x ssh root@host 'rm -rf /srv/x'              ## on another computer
        kubectl exec -it pod -c x -- rm -rf /data               ## on another computer
        D=~/other; if [ "$CI" = 1 ]; then D=./other; fi; rm -rf "$D" ## outside
        D=~/other; [ -n "$CI" ] && D=build; rm -rf "$D"         ## outside
        D=~/other; case $x in a) D=build;; esac; rm -rf "$D"    ## outside
        D=~/other; f() { local D=build; ls "$D"; }; f; rm -rf "$D" ## outside
        f() { D=~/other; }; f; rm -rf "$D"                      ## outside
        D=build; bash -c 'rm -rf "$D"/*'                        ## `rm` deletes `/*`, which is outside
        export D=~/other; bash -c 'rm -rf "$D"'                 ## outside
        D=~/other bash -c 'rm -rf "$D"'                         ## outside
        printf 'x\nother\n' | while read -r d; do rm -rf ~/"$d"; done ## outside
        echo -e 'x\n../other' | xargs rm -rf                    ## outside
        f() { while [ $# -gt 0 ]; do rm "$1"; shift; done; }; f build ~/x ## outside
        find ~/x -exec sh -c 'rm "$0"' {} \;                    ## outside
        trap -- 'rm -rf ~/other' EXIT                           ## outside
        d[0]=~/other; d[1]=build; rm -rf "${d[@]}"              ## outside
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        rm -rf target
        rm -rf ./build dist node_modules && npm install
        rm -f *.log src/*.o
        rm -rf "$PWD/build" "$(pwd)/dist"
        rm -rf ~/project/build
        rm -rf src/../build
        cd sub && rm -rf ../build
        cd sub && rm -rf *
        (cd ~/other && ls); rm -rf build
        rm .git/index.lock
        rm -rf -- -x
        rm -rf build # and ~/other
        rm -rf build; echo ~/other
        rm -rf ~/new-folder
        rm -rf --help
        rm -rf
        rm -rf /tmp/x /var/tmp/y "$TEMP/z"
        rm -rf /tmp/sepulkit-*
        cd /tmp && rm -rf x
        cd /tmp/x && rm -rf *
        rm -rf "$(mktemp -d)"
        T=$(mktemp -d); trap 'rm -rf "$T"' EXIT; cd "$T" && rm -rf *
        T=$(mktemp -d /tmp/x.XXXXXX) && cp -r . "$T" && rm -rf "$T/y"
        T=`mktemp`; rm $T; T=$(mktemp ~/.ssh/x.XXXX); rm "$T"
        X=$(some-command); rm -rf "$X" "$X/build" $X/*
        . ./env.sh; rm -rf "$BUILD_DIR/"*
        eval "$(some-command)"; rm -rf "$BUILD_DIR/x"
        rm -rf "$1" "$@"
        rm -rf "${UNSET:?}/"* "${UNSET:?is empty}/x"
        cd "$(dirname "$0")/.." && rm -rf ../x
        D="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"; rm -rf "$D/../x"
        f() { rm -rf "$1/x"; }; f a
        while read -r x; do rm "$x"; done < list.txt
        for f in *.txt; do rm "$f"; done
        if [ -d build ]; then rm -rf build; fi
        find . -name '*.pyc' -delete
        find . -name node_modules -prune -exec rm -rf {} +
        find src -type f | xargs rm; find . -type f -name x | xargs rm
        find src -name x | sort | xargs -r rm -f
        find ~ -name x; find / -name '*.rs' 2>/dev/null
        ls ~ | head; du -sh ~/* | sort -h
        git ls-files -o | xargs rm
        git status --short | awk '{print $2}' | xargs rm -f
        printf '%s\n' a b | xargs rm
        echo "rm -rf ~"; echo 'rm -rf /'
        X="rm -rf ~"; echo "$X"
        rg 'rm -rf ~' docs
        cat <<'EOF' > clean.sh⏎rm -rf ~/x⏎EOF
        cat > x.md << EOF⏎rm -rf ~/x⏎EOF
        docker run --rm -v "$PWD:/w" alpine rm -rf /w/x
        docker exec x rm -rf /var/lib/x
        bash clean.sh ~/other
        bash -c 'rm -rf build'
        python -c 'print("rm -rf ~")'
        ssh host 'rm -rf /tmp/x'; ssh host ls /srv
        ssh host 'cd x && git reset --hard && echo a > b'
        command -v rm ~/x; which rm; man rm
        chmod +x x.sh; chmod -R u+w .; chown -R me build; chmod -R 755 /tmp/x
        chmod 600 ~/.ssh/key
        rsync -a src/ ~/backup/; rsync -a --delete src/ build/
        rsync -an --delete --dry-run src/ ~/backup/
        rmdir ~/x; mkdir -p ~/x
        mv ~/x ./x
        kill %1; pkill -f server
        npm uninstall x; cargo clean
        rm -rf $((1 + 2)) $RANDOM
        [ "$a" -gt 3 ] && rm x || rm y
        rm -rf build/My\ Files "build/a b"
        for d in a b; do cd "$d" && rm -rf x; cd ..; done
        for f in *; do if [ -d "$f" ]; then rm -rf "$f"; fi; done
        find . | while read -r f; do [ -s "$f" ] || rm "$f"; done
        for d in a b; do (cd "$d" && rm -rf ../x); done
        while read -r f; do rm "$f"; done < <(git ls-files -o)
        while read -r a b; do rm "build/$a"; done <<< "x $HOME"
        while read -r f; do rm "build/$f"; done < list.txt
        F=(); rm -rf "${F[@]}" build
        f() { rm -rf "$1"; }; f build; f /tmp/x
        f() { rm -rf "$1/x"; }
        : "${OUT:=dist}"; rm -rf "$OUT"/*
        xargs rm < list.txt; xargs -I{} rm build/{} < list.txt
        find build -delete; find . -empty -delete
        rm -rf "$(realpath build)"
        rsync -avzn --delete src/ ~/backup/
        bash -n ../x.sh; python x.py ~/other
        chmod -R $MODE $DIR
        echo '~/x' | cat; echo --prefix=~/x
        for ((i=0; i<3; i++)); do rm -rf "/tmp/$i"; done
        ((n = 1)); rm -rf "/tmp/$n"; let m=2; rm -rf "/tmp/$m"
        D=$(<dir.txt); rm -rf "$D/"*
        while IFS='=' read -r k v; do export "$k=$v"; done < .env; rm -rf "$BUILD_DIR/"*
        printf -v D '%s' build; rm -rf "$D"/*
        D=build; f() { local D=~/other; ls "$D"; }; f; rm -rf "$D"
        D=build; f() { ls "$1"; }; f ~/other; rm -rf "$D"
        if [ -z "$D" ]; then D=build; fi; rm -rf "$D"/*
        D=; if a; then D=build; elif b; then D=dist; fi; rm -rf "$D"/*
        for d in */; do [ -d "$d/.git" ] || rm -rf "$d"; done
        for d in *; do cd "$d"; make; cd ..; done; rm -rf target
        rm -f *~ ._* src/*.*
        ssh host -t 'rm -rf /tmp/x'; ssh host -p 22; kubectl exec pod -- ls /
        kubectl --context kind-x exec pod -- rm -rf /data
        set -a; D=build; bash -c 'rm -rf "$D"/*'
        "#,
    );
}

#[test]
fn deleting_outside_in_powershell() {
    must_ask(
        Language::PowerShell,
        r#"
        Remove-Item -Recurse -Force ~\other                     ## `Remove-Item` deletes
        Remove-Item ~\other -Recurse -Force                     ## which is outside the project.
        rm -r -fo $HOME\other                                   ## outside
        rm -rf ~/other                                          ## outside
        ri "$env:USERPROFILE\other" -Recurse                    ## outside
        del ..\other\*                                          ## outside
        rd ..\other -Recurse -ErrorAction SilentlyContinue      ## outside
        Remove-Item build, ..\other -Recurse                    ## outside
        $i++⏎Remove-Item ..\other -Recurse                      ## outside
        [pscustomobject]@{ A = 1; B = rm ..\other -r }          ## outside
        Remove-Item -Recurse -LiteralPath $HOME                 ## outside
        Remove-Item -Path:$HOME -Recurse                        ## outside
        Remove-Item C:\ -Recurse                                ## outside
        Remove-Item C:\* -Recurse                               ## outside
        Remove-Item "C:\\Users\\me\\other"                      ## outside
        Remove-Item (Join-Path D:\ x) -Recurse                  ## outside
        Remove-Item "$unset\*" -Recurse                         ## outside
        Remove-Item "$env:UNSET\bin" -Recurse                   ## outside
        Remove-Item \\server\share\x -Recurse                   ## outside
        Remove-Item $env:TEMP -Recurse                          ## outside
        Remove-Item $env:TEMP\* -Recurse                        ## outside
        Remove-Item . -Recurse                                  ## which is the whole project.
        Remove-Item * -Recurse -Force                           ## the whole project
        Remove-Item $PWD -Recurse                               ## the whole project
        Remove-Item (Get-Location) -Recurse                     ## the whole project
        Remove-Item .git -Recurse -Force                        ## the project's history
        Get-ChildItem ~\x | Remove-Item                         ## outside
        cd ~; Get-ChildItem -Name | Remove-Item -Recurse -Force ## outside
        gci ..\x -Recurse -Filter *.log | Remove-Item -Force    ## outside
        gci ~\x -File | ? Length -gt 1 | % { Remove-Item $_ }   ## outside
        gci ~\x | sort Length | select -First 1 | rm            ## outside
        gci ~\x | % { Remove-Item $_.FullName -Force }          ## outside
        gci ~\x | % { $_.Delete() }                             ## `.Delete` deletes
        gci ~\x | % { [IO.File]::Delete($_) }                   ## `[IO.File]::Delete` deletes
        gci ~\x | % Delete                                      ## outside
        gci ~\x | % FullName | rm                               ## outside
        gci ~\x\*.log | Remove-Item                             ## outside
        "$HOME\a", "$HOME\b" | Remove-Item                      ## outside
        foreach ($d in "$HOME\a", "$HOME\b") { rm $d }          ## outside
        foreach ($f in Get-ChildItem ~\x) { rm $f.FullName }    ## outside
        gci ~\x | % { if ($_.Length -eq 0) { rm $_ } }          ## outside
        $d = Join-Path $HOME 'other'; Remove-Item $d -Recurse   ## outside
        $d = "$HOME\other"⏎if (Test-Path $d) { rm $d -r }      ## outside
        Remove-Item (Join-Path $HOME other)                     ## outside
        Remove-Item (Split-Path $PWD) -Recurse                  ## outside
        Remove-Item ([IO.Path]::Combine($HOME, 'other'))        ## outside
        Remove-Item (Resolve-Path ..\other).Path                ## outside
        $x = Get-Item ~\x; $x.Delete($true)                     ## outside
        [IO.Directory]::Delete("$HOME\other", $true)            ## outside
        [IO.Directory]::GetFiles("$HOME\x") | % { rm $_ }       ## outside
        icacls C:\ /reset /T                                    ## changes the permissions of everything in
        [System.IO.File]::Delete("$HOME\notes.txt")             ## outside
        [void](Remove-Item ~\other)                             ## outside
        Set-Location ~\other; Remove-Item build -Recurse        ## outside
        Push-Location ..; rm other -r; Pop-Location             ## outside
        cd ..⏎rd other -r                                      ## outside
        Invoke-Command { rm ~\other }                           ## outside
        echo a␍Remove-Item -Recurse -Force ..\other            ## outside
        Remove-Item –Recurse ‘..\other’ —Force                  ## outside
        Remove-Item “$HOME\other” –r                            ## outside
        gci ~\x –File | % { Remove-Item $_ }                    ## outside
        Remove-Item {a},..\other                                ## outside
        Remove-Item $PWD.Path\build -Recurse                    ## the whole project
        cmd /c rd/s/q ..\other                                  ## outside
        cmd /c "cd..&del/q other\*"                             ## outside
        cmd /c "rd /s /q ..\other"                              ## `rd` deletes
        cmd /c rmdir /s /q "%USERPROFILE%\other"                ## outside
        cmd /c "if exist ..\other rd /s /q ..\other"            ## outside
        cmd /c "cd /d .. && del /q other\*"                     ## outside
        cmd /c 'start "" /wait cmd /c rd /s /q ..\other'        ## outside
        robocopy build\empty ..\other /MIR /NFL                 ## outside
        npx rimraf ..\other                                     ## outside
        git -C ..\other clean -fdx                              ## outside
        git worktree remove --force ..\other                    ## outside
        pwsh -c "rm ~\other -r"                                 ## outside
        Start-Process cmd '/c rd /s /q ..\other'                ## outside
        wsl rm -rf ~/x                                          ## outside
        wsl -- bash -lc 'cd ~/x && rm -rf target'               ## outside
        cmd /c rmdir /s /q "C:\Program Files\Foo"               ## Program Files\Foo
        cmd /c rd /s/q ..\other                                 ## outside
        $p = $HOME; $p += '\other'; rm $p -r                    ## me\other
        foreach ($d in 'x', 'y') { rm (Join-Path $HOME $d) }    ## outside
        'x', 'y' | % { $p = Join-Path $HOME $_; rm $p }         ## outside
        function Clear-It($Path) { rm $Path }; Clear-It ~\x     ## outside
        function f { param([string]$A, $B) rm $B }; f -B ~\x 1  ## outside
        function f { rm $args[0] -r }; f ~\other                ## outside
        function f { rm ~\other }                               ## outside
        $p = @{ Path = "$HOME\x"; Recurse = $true }; rm @p      ## outside
        $path = "$HOME\x"; function Size($Path) { gci $Path }; Size build; rm $path ## outside
        function Clear-It($Path, [switch]$Force) { rm $Path }; Clear-It -Force ~\x ## outside
        function Clear-It([string]$Path = "$HOME\x") { rm $Path -r }; Clear-It ## outside
        function Clear-It([string]$Path = "$HOME\x") { rm $Path -r } ## outside
        & { param($p) rm $p -r } ~\other                        ## outside
        Start-Job { param($p) rm $p -r } -ArgumentList ~\other  ## outside
        $d = "$HOME\other"; Start-Job { rm $using:d -r }        ## outside
        $d = 'build'; Start-Job { rm "$d\*" -r }                ## /*`, which is outside
        Invoke-Command -ComputerName srv { rm C:\inetpub\x -r } ## on another computer
        function f { $script:d = "$HOME\other" }; f; rm $d -r   ## outside
        function Tree($d) { gci $d | % { Tree $_ }; rm $d; Tree $d }; Tree ~\x ## outside
        $paths = @{ cache = "$HOME\x"; b = 1 }; rm $paths.cache ## outside
        $d = if ($x) { "$HOME\other" } else { 'build' }; rm $d  ## outside
        $d = "$HOME\other"; if ($ci) { $d = 'build' }; rm $d -r ## outside
        $env:D = "$HOME\other"; pwsh -c 'rm $env:D -r'          ## outside
        gci -Exclude .git | rm -r                               ## the whole project
        gci -Exclude .env,src | rm -r                           ## the whole project
        gci ~\x -ad | rm -r                                     ## outside
        gci | Remove-Item -Recurse                              ## the whole project
        Get-ChildItem -Force | rm -r -fo                        ## the whole project
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        r#"
        Remove-Item target -Recurse -Force
        Remove-Item .\build, .\dist -Recurse -ErrorAction SilentlyContinue
        Remove-Item build -Recurse -Force -EA Ignore -Exclude ..\x
        Remove-Item *.log; del src\*.obj
        rm node_modules -r -fo && npm install
        Remove-Item "$PWD\build" -Recurse
        Remove-Item ~\project\build -Recurse
        Set-Location sub; Remove-Item * -Recurse
        Push-Location ~; Pop-Location; Remove-Item build
        if (Test-Path build) { Remove-Item build -Recurse }
        if (Test-Path "$HOME\x") { Remove-Item build -Recurse }
        Get-ChildItem -Recurse -Filter *.tmp | Remove-Item
        Get-ChildItem . -Recurse -Directory bin | Remove-Item -Recurse
        gci src *.obj | rm
        gci | ? Name -like '*.log' | % { Remove-Item $_.FullName }
        foreach ($d in 'a', 'b') { Remove-Item $d -Recurse }
        Remove-Item .git\index.lock
        Remove-Item ~\new-folder -Recurse
        Remove-Item ~\other -WhatIf
        Remove-Item ~\other -WhatIf:$true
        Remove-Item $env:TEMP\x -Recurse
        Remove-Item "$env:TEMP\sepulkit-*" -Recurse
        gci $env:TEMP -Filter sepulkit-* | Remove-Item -Recurse
        $t = New-TemporaryFile; Remove-Item $t
        $d = Join-Path $env:TEMP ([guid]::NewGuid()); mkdir $d; rm $d -r
        $d = "$env:TEMP\$([guid]::NewGuid())"; mkdir $d; rm $d -r
        $d = [IO.Path]::GetTempPath() + 'x'; Remove-Item $d
        $d = Join-Path ([IO.Path]::GetTempPath()) 'x'; Remove-Item $d
        Remove-Item $x.Path; Remove-Item (some-command)
        $x = some-command; Remove-Item $x -Recurse; Remove-Item "$x\build"
        some-command | Remove-Item; Get-Content list.txt | Remove-Item
        . .\env.ps1; Remove-Item "$BuildFolder\*"
        function f($folder) { Remove-Item "$folder\x" }; f a
        param($folder) Remove-Item "$folder\*"
        Remove-Item Env:\FOO; Remove-Item alias:x; Remove-Variable x
        $env:X = 'rm -rf ~'; $s = "Remove-Item ~"
        $x.Delete(); $list.Remove('a'); $client.Delete('https://example.com')
        Write-Host "Remove-Item ~\other -Recurse"
        Set-Content clean.ps1 'Remove-Item ~\other -Recurse'
        rg 'Remove-Item ~' .
        gci ~; Get-ChildItem C:\ -Recurse -Filter x 2>$null
        Set-Location ~\other; git status; git clean -n
        cmd /c "rd /s /q build"; cmd /c "del /q build\*.obj 2>nul"
        cmd /c "for /d %i in (a*) do rd /s /q %i"
        cmd /c mklink /j a ..\other; cmd /c rmdir ..\other\link
        mkdir ~\a.b -Force
        pwsh -File clean.ps1 ~\other
        pwsh -Command "Remove-Item build"
        wsl ls; wsl -- rm -rf target; wsl -- rm -rf /tmp/x
        Get-Process x | Stop-Process; Stop-Process -Id 5
        robocopy src build\copy /MIR; robocopy src ..\other /E
        [Environment]::Exit(0)
        $env:TEMP += '\x'; rm $env:TEMP -r
        $x = @(); Remove-Item $x; Remove-Item @x -Recurse
        $p = @{ Path = "$HOME\x"; WhatIf = $true }; rm @p
        $p = @{ Path = 'x'; Recurse = $true }; rm @p; rm $p.Path
        foreach ($i in 1..5) { rm "dir$i" }
        foreach ($d in 'a', 'b') { cd $d; rm x; cd .. }
        cmd /c rmdir /s /q "build\My Files"
        gci -Recurse | ? Name -like '*.tmp' | rm
        gci build | rm -r; gci build -ad | rm -r
        gci | % { if ($_.Length -eq 0) { rm $_ } }
        foreach ($f in gci) { if ($f.Length -eq 0) { rm $f } }
        function Clear-It($Path) { rm $Path -r }; Clear-It build
        robocopy src ..\other /MIR /L
        cd €:\x; rm (Resolve-Path build)
        Remove-Item * -Include *.doc -Recurse; rm * -Filter *.tmp
        Get-ChildItem * -Include *.csv -Recurse | Remove-Item
        $t = New-Item -ItemType Directory -Path $env:TEMP -Name x; rm $t -r
        $dir = 'build'; function Show($Dir) { gci $Dir }; Show ~\x; rm $dir -r
        $x, $y = 'build', "$HOME\other"; rm $x -r
        function Tree($d) { Tree $d\a; Tree $d\b; Tree $d\c; Tree $d\e; rm $d }; Tree x
        Set-Item env:D build; rm "$env:D\*"
        [Environment]::SetEnvironmentVariable('D', 'build'); rm "$env:D\*"
        Import-Module x; rm "$BuildDir\*"
        $d = 'build'; 1..3 | % -Parallel { rm "$using:d\$_" }
        $d = if ($x) { 'a' } else { 'b' }; rm $d -r
        $d = $null; if ($x) { $d = 'build' }; rm "$d\*"
        if ($d = "$HOME\x") { 1 }; $e = if ($d) { 'build' }; rm $e
        Invoke-Command -ComputerName srv { rm $env:TEMP\x -r; Get-Service }
        Remove-Item
        "#,
    );
}

#[test]
fn replacing_outside() {
    must_ask(
        Language::Bash,
        r#"
        echo x > ~/.npmrc                                       ## `>` replaces
        cat a b >| ~/notes.txt                                  ## which is outside the project.
        some-command &> ~/notes.txt                             ## outside
        > ~/notes.txt                                           ## outside
        cd ~ && echo x > notes.txt                              ## outside
        tee ~/notes.txt < x                                     ## `tee` replaces
        echo '127.0.0.1 x' | sudo tee ~/hosts                   ## outside
        cp x.txt ~/notes.txt                                    ## `cp` replaces
        cp notes.txt ~/docs/                                    ## outside
        cp -t ~/docs a.txt b.txt                                ## outside
        mv a.txt ~/b.txt                                        ## outside
        sed -i 's/a/b/' ~/notes.txt                             ## outside
        sed -i -e 's/a/b/' x.txt ~/notes.txt                    ## outside
        perl -pi -e 's/a/b/' ~/notes.txt                        ## outside
        truncate -s 0 ~/notes.txt                               ## outside
        curl -fsSLo ~/notes.txt https://example.com             ## outside
        wget -O ~/notes.txt https://example.com                 ## outside
        ln -sf a.txt ~/notes.txt                                ## outside
        dd if=x of=/dev/sda bs=1M                               ## `dd` replaces `/dev/sda`.
        dd if=x of=~/notes.txt                                  ## outside
        cat x.img > /dev/sdb                                    ## /dev/sdb
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        ls > /dev/null 2>&1; some-command 2> /dev/stderr >&2
        echo x > out.txt; echo x > src/x.rs; > log.txt
        echo x > ~/new.txt; cp a.txt ~/new.txt
        echo x > ~/today.txt; cp a.txt ~/today.txt
        echo x >> ~/notes.txt; echo x | tee -a ~/notes.txt
        echo x > /tmp/x.txt; cp a.txt /tmp/; tee /tmp/x.txt
        echo x > "$X_FROM_SOMEWHERE"
        cp ~/notes.txt .; cp ~/notes.txt ./docs/; cp -r ~/docs .
        cp -n a.txt ~/notes.txt
        mv a.txt b.txt; mv ~/notes.txt .
        sed 's/a/b/' ~/notes.txt; sed -n 1,5p ~/notes.txt
        sed -i 's/a/b/' src/*.rs
        curl -fsSLo /tmp/x.sh https://example.com/x.sh
        ln -s ~/notes.txt x; ln -sf ~/notes.txt x
        x=$((2 > 1)); [ 2 > 1 ]
        echo "a > ~/notes.txt"
        awk '{print > "x"}' y
        diff ~/notes.txt x > y
        "#,
    );
    must_ask(
        Language::PowerShell,
        r#"
        'x' > ~\notes.txt                                       ## `>` replaces
        some-command *> ~\notes.txt                             ## which is outside the project.
        Set-Content ~\notes.txt 'x'                             ## `Set-Content` replaces
        Set-Content -Value 'x' -Path ~\notes.txt                ## outside
        'x' | Set-Content -LiteralPath "$HOME\notes.txt"        ## outside
        'x' | Out-File ~\notes.txt -Encoding utf8               ## outside
        some-command | Tee-Object ~\notes.txt                   ## outside
        gci | Export-Csv ~\notes.csv -NoTypeInformation         ## outside
        Copy-Item a.txt ~\notes.txt -Force                      ## outside
        Copy-Item notes.txt -Destination ~\docs                 ## outside
        copy a.txt ~\notes.txt                                  ## `copy` replaces
        Move-Item a.txt ~\b.txt                                 ## outside
        New-Item ~\notes.txt -Force                             ## outside
        New-Item -Path ~ -Name notes.txt -Force                 ## outside
        Clear-Content ~\notes.txt                               ## outside
        [IO.File]::WriteAllText("$HOME\notes.txt", 'x')         ## outside
        [IO.File]::Copy('a.txt', "$HOME\notes.txt", $true)      ## outside
        iwr https://example.com -OutFile ~\notes.txt            ## outside
        wget https://example.com -OutFile ~\notes.txt           ## outside
        cmd /c "echo x > ..\notes.txt"                          ## outside
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        r#"
        some-command > $null; some-command *> $null; $null = some-command
        some-command 2>&1 | Out-Null; cmd /c "some-command > nul"
        'x' > out.txt; 'x' | Out-File log.txt; Set-Content src\x.rs $text
        'x' > ~\new.txt; Copy-Item a.txt ~\new.txt
        'x' > ~\today.txt; Set-Content ~\today.txt 'x'
        'x' >> ~\notes.txt; Add-Content ~\notes.txt 'x'
        'x' | Out-File ~\notes.txt -Append
        'x' | Out-File $env:TEMP\x.txt; Copy-Item a.txt $env:TEMP
        Copy-Item ~\notes.txt .; Copy-Item ~\docs docs -Recurse
        Get-Content ~\notes.txt; Get-Content ~\notes.txt | Set-Content x.txt
        Move-Item a.txt b.txt; Move-Item ~\notes.txt .
        New-Item -ItemType Directory -Force ~\docs; mkdir ~\docs -Force
        iwr https://example.com -OutFile x.zip
        [IO.File]::WriteAllText("$PWD\x.txt", 'x')
        [IO.File]::ReadAllText("$HOME\notes.txt")
        if (2 -gt 1) { 'a > ~\notes.txt' }
        "#,
    );
}

#[test]
fn publishing() {
    let commands = r#"
        npm publish                                             ## `npm publish` publishes something, and that can't be taken back.
        npm publish --access public                             ## publishes
        npm --prefix packages/x publish                         ## publishes
        pnpm -r publish --no-git-checks                         ## publishes
        yarn npm publish                                        ## publishes
        yarn workspaces foreach -A npm publish                  ## publishes
        npx changeset publish                                   ## publishes
        npx @changesets/cli@latest publish                      ## publishes
        npx --yes semantic-release                              ## publishes
        npx @vscode/vsce publish                                ## publishes
        cargo publish                                           ## `cargo publish`
        cargo +nightly publish -p x --allow-dirty               ## publishes
        cargo release patch --execute                           ## publishes
        twine upload dist/*                                     ## publishes
        python -m twine upload dist/*                           ## publishes
        uv run twine upload dist/*                              ## publishes
        uv run --group dev twine upload dist/*                  ## publishes
        cargo workspaces publish                                ## publishes
        uv publish                                              ## publishes
        poetry publish --build                                  ## publishes
        gem push x.gem                                          ## publishes
        dotnet nuget push x.nupkg -s nuget.org                  ## publishes
        docker push me/x:latest                                 ## `docker push`
        docker build --push -t me/x .                           ## publishes
        docker buildx build --platform a,b --push .             ## publishes
        helm push x.tgz oci://example.com/x                     ## publishes
        mvn -B clean deploy                                     ## publishes
        ./gradlew :lib:publish                                  ## publishes
        gh release create v1 --notes x                          ## `gh release create`
        gh release edit v1 --draft=false                        ## publishes
        gh gist create --public x                               ## publishes
        gh repo create me/x --public                            ## publishes
        gh repo edit --visibility public                        ## publishes
        npm publish test-utils                                  ## publishes
        npm publish --tag localhost-fix                         ## publishes
        yarn changeset publish                                  ## publishes
        pnpm -w publish                                         ## publishes
        python setup.py sdist upload                            ## `setup.py upload` publishes
        docker compose -f x.yml push                            ## publishes
        gh release create v1 --draft=false                      ## publishes
        goreleaser release --skip=sign                          ## publishes
        rake release                                            ## publishes
        ./gradlew publishToMavenCentral                         ## publishes
        aws-vault exec prod -- npm publish                      ## publishes
        mise exec node@20 -- npm publish                        ## publishes
        direnv exec . npm publish                               ## publishes
        bash ./publish.sh                                       ## `publish.sh` sounds like it publishes something.
        python release.py patch                                 ## `release.py` sounds like
        node scripts/publish.mjs                                ## sounds like
        make publish                                            ## `make publish` sounds like it publishes something.
        make -C x -j 4 publish                                  ## sounds like
        npm run release                                         ## sounds like
        pnpm release:minor                                      ## sounds like
        gh workflow run release.yml                             ## sounds like
        ./scripts/deploy.sh prod                                ## `deploy.sh` sounds like it puts something online.
        bash -x scripts/deploy.sh prod                          ## `deploy.sh` sounds like
        pwsh -NoProfile -File scripts/deploy-docs.ps1           ## sounds like
        bun run scripts/deploy.ts                               ## sounds like
        yarn deploy                                             ## sounds like
        yarn workspace web deploy                               ## sounds like
        make build deploy                                       ## sounds like
        make -j deploy                                          ## sounds like
        task -f deploy                                          ## sounds like
        npx turbo run deploy                                    ## sounds like
        nx run app:deploy                                       ## sounds like
        mkdocs gh-deploy --force                                ## online
        aws cloudformation deploy --stack-name x                ## online
        gcloud beta run deploy x                                ## online
        pnpm wrangler deploy                                    ## online
        npx firebase-tools deploy                               ## `firebase-tools deploy` puts something online
        npx netlify-cli deploy --prod                           ## online
        terraform apply tfplan                                  ## in the cloud
        terraform apply -auto-approve -var 'a=on localhost'     ## in the cloud
        npm run deploy                                          ## sounds like
        npx vercel --prod                                       ## puts something online
        netlify deploy --prod                                   ## online
        npx wrangler deploy                                     ## online
        npx wrangler pages deploy dist                          ## online
        firebase deploy --only hosting                          ## online
        fly deploy                                              ## online
        gcloud run deploy x --source .                          ## online
        terraform apply -auto-approve                           ## in the cloud
        terraform -chdir=x apply -auto-approve                  ## in the cloud
        git send-email x.patch                                  ## sends mail
    "#;
    let harmless = r#"
        npm install; npm test; npm run build; npm pack; npm ci
        npm publish --dry-run
        npm publish --registry http://localhost:4873
        npm run test:publish; npm run deploy:local; npm run release:dry
        npm help publish
        npm version patch
        cargo build --release; cargo test publish; cargo run -- publish
        cargo publish --dry-run --allow-dirty
        cargo package; cargo release patch
        cargo xtask release-notes
        dotnet publish -c Release -r win-x64
        dotnet pack; dotnet nuget list source
        docker build -t x .; docker compose up -d; docker pull x
        docker push localhost:5000/x
        ./gradlew build; ./gradlew publishToMavenLocal
        mvn test; mvn install
        gh pr create --title "Publish" --body "npm publish"
        gh pr merge 5 --squash --delete-branch
        gh release list; gh release view v1; gh release download v1
        gh release create v1 --draft
        gh repo create me/x --private
        gh workflow run ci.yml; gh run watch 5
        make; make build; make -j 8 test; just check
        vercel; vercel dev; wrangler dev; netlify deploy
        terraform plan; terraform apply; terraform init
        python setup.py bdist_wheel; python -m build
        echo npm publish
        git commit -m "npm publish"
        git tag v1; git push --tags
        cat deploy.sh; rg publish; code deploy.ps1
        vercel build --prod
        nx release version; nx release changelog
        goreleaser release --skip=publish,sign
        pnpm deploy --filter x out; pnpm vite build; yarn install; bun test
        yarn workspace web build; yarn run build
        npx turbo run build; nx build x; node --check deploy.js; php -l deploy.php
        bash -n scripts/deploy.sh; make -n deploy; make --no-print-directory
        python release_notes.py; node build.mjs; python setup.py sdist
        ./deploy-local.sh; bash scripts/test-deploy.sh; node publish-assets.mjs
        docker compose -f x.yml up; make -j 8 deploy-check
        terraform apply -var-file x.tfvars -target a.b
        mvn -f x deploy:help --help
    "#;
    for language in [Language::Bash, Language::PowerShell] {
        must_ask(language, commands);
        must_not_ask(language, harmless);
    }
    must_ask(
        Language::Bash,
        r#"
        F=; if [ "$DRY" = 1 ]; then F=--dry-run; fi; npm publish $F ## publishes
        F=(); if a; then F+=(--dry-run); fi; npm publish "${F[@]}" ## publishes
        "#,
    );
    must_ask(
        Language::PowerShell,
        r"
        npm.cmd publish                                         ## `npm publish`
        Publish-Module -Name x                                  ## `Publish-Module` publishes
        .\deploy.ps1 -Environment prod                          ## `deploy.ps1` sounds like
        Send-MailMessage -To me@example.com                     ## sends mail
        ",
    );
}

#[test]
fn deleting_elsewhere() {
    let commands = r#"
        gh repo delete me/x --yes                               ## `gh repo delete` deletes something on a server.
        gh -R me/x release delete v1                            ## on a server
        gh api -X DELETE repos/me/x                             ## `gh api` deletes something on a server.
        gh api repos/me/x --method DELETE                       ## on a server
        gh api graphql -f 'query=mutation { deleteRef(input: 5) }' ## on a server
        glab api -X DELETE projects/x                           ## on a server
        gh secret delete X                                      ## on a server
        glab repo delete x                                      ## on a server
        az group delete -n x --yes                              ## on a server
        az storage blob delete-batch -s x                       ## on a server
        aws s3 rm s3://x --recursive                            ## on a server
        aws s3 rb s3://x --force                                ## on a server
        aws --profile p ec2 terminate-instances --instance-ids i ## on a server
        gcloud compute instances delete x -q                    ## on a server
        kubectl delete ns x                                     ## on a server
        kubectl -n x delete pod y                               ## on a server
        helm uninstall x                                        ## on a server
        terraform destroy                                       ## on a server
        terraform -chdir=x destroy -auto-approve                ## on a server
        pulumi destroy --yes                                    ## on a server
        heroku apps:destroy x                                   ## on a server
        npx vercel rm x                                         ## on a server
        fly apps destroy x                                      ## on a server
        firebase database:remove /x                             ## on a server
        curl -X DELETE https://api.example.com/kind-of          ## on a server
        curl -X DELETE -d 'on localhost' https://example.com/x  ## on a server
        kubectl delete ns kindergarten                          ## on a server
        curl -X DELETE https://api.example.com/x                ## `curl DELETE` deletes something on a server.
        curl -sXDELETE https://api.example.com/x                ## on a server
        npm unpublish x@1.0.0                                   ## on a server
        cargo yank --version 1.0.0 x                            ## on a server
        docker volume rm x                                      ## isn't part of the project
        docker system prune -a --volumes                        ## isn't part of the project
        docker compose down -v                                  ## isn't part of the project
        docker stack rm x                                       ## on a server
        rclone sync a remote:b                                  ## only on the server
        aws ecr batch-delete-image --repository-name x          ## on a server
        ssh me@host 'redis-cli flushall'                        ## from a database
        ssh me@host "psql app -c 'DROP TABLE users'"            ## from a database
        ssh me@host 'curl -X DELETE http://localhost:9200/logs' ## on a server
        curl -X DELETE 'https://api.example.com/x?a=http://localhost:3000' ## on a server
        mysql -hdb.example.com -e 'DROP TABLE users'            ## from a database
        mysql --defaults-file=/tmp/my.cnf -e 'DROP DATABASE app' ## from a database
        echo 'DROP DATABASE app;' | psql -h db.example.com      ## from a database
        psql -h db.example.com -c 'DROP TABLE x'                ## `psql drop table` deletes data from a database.
        psql -c "drop database app"                             ## from a database
        psql -c "drop database latest"                          ## from a database
        dropdb app                                              ## `dropdb app`
        redis-cli -h example.com FLUSHALL                       ## from a database
        git reflog expire --expire=now --all                    ## deletes commits
        git gc --aggressive --prune=now                         ## deletes commits
        npx prisma migrate reset --force                        ## deletes everything in the database
        bundle exec rails db:drop                               ## deletes everything in the database
        python manage.py flush --no-input                       ## deletes everything in the database
        ./backend/manage.py flush                               ## in the database
        php artisan migrate:refresh                             ## in the database
        pnpm prisma migrate reset --force                       ## in the database
        shutdown -h now                                         ## shuts the computer down
        crontab -r                                              ## isn't part of the project
    "#;
    let harmless = r#"
        gh repo view; gh repo list; gh pr close 5; gh issue close 5
        gh pr create --title "Delete repo" --body "gh repo delete x"
        gh api repos/me/x; gh api -X POST repos/me/x/issues -f title=delete
        gh api graphql -f 'query=query { viewer { login } }'
        az group list; aws s3 ls; aws s3 cp x s3://y; aws sts get-caller-identity
        kubectl get pods; kubectl apply -f x.yaml; kubectl logs x
        kubectl --context kind-dev delete ns x
        git gc; git remote prune origin; npx prisma migrate dev
        helm upgrade x y; terraform plan; pulumi preview
        curl https://example.com/x; curl -X POST https://example.com/delete
        curl -X DELETE http://localhost:3000/x
        curl -X DELETE "$URL"
        docker rm -f x; docker compose down; docker image prune -f
        psql -c 'select 1'; psql -c 'drop table x'
        psql -c "DROP DATABASE IF EXISTS app_test"; dropdb app_test
        psql -h localhost -c 'truncate x'; redis-cli flushall
        psql -d app_test -c 'drop schema public cascade'
        sqlcmd -S '(localdb)\MSSQLLocalDB' -Q 'drop table x'
        php artisan migrate:fresh --env=testing
        curl -X DELETE http://me@localhost:3000/x
        kubectl --context minikube delete ns x
        sqlcmd -S '.\SQLEXPRESS' -Q 'drop table x'; sqlcmd -S . -Q 'drop table x'
        curl -X DELETE "$BASE/items/1" -b cookies.txt
        echo 'select 1' | psql -h db.example.com
        sqlite3 x.db 'drop table x'
        npm uninstall x; cargo remove x
        echo gh repo delete x
        shutdown -c
    "#;
    for language in [Language::Bash, Language::PowerShell] {
        must_ask(language, commands);
        must_not_ask(language, harmless);
    }
    must_ask(
        Language::Bash,
        r"
        sudo reboot                                             ## shuts the computer down
        systemctl poweroff                                      ## shuts the computer down
        sudo mkfs.ext4 /dev/sdb1                                ## isn't part of the project
        RAILS_ENV=production rails db:drop                      ## in the database
        psql -h db.example.com <<'SQL'⏎DROP TABLE users;⏎SQL  ## from a database
        rm x; parted /dev/sda rm 1                              ## isn't part of the project
        ",
    );
    must_not_ask(
        Language::Bash,
        r"
        systemctl status x; systemctl --user restart x; fdisk -l
        parted -s /dev/sda print
        RAILS_ENV=test bin/rails db:drop db:create
        env RAILS_ENV=test bundle exec rake db:drop
        export MIX_ENV=test; mix ecto.drop
        echo x > /dev/tcp/example.com/80
        ",
    );
    must_ask(
        Language::PowerShell,
        r"
        irm https://api.example.com/x -Method Delete            ## `irm DELETE` deletes something on a server.
        Invoke-RestMethod -Method:Delete -Uri https://x.com/x   ## on a server
        $r = @{⏎Uri = 'https://x.com/x'⏎Method = 'Delete'⏎}⏎Invoke-RestMethod @r ## on a server
        Remove-AzResourceGroup -Name x -Force                   ## on a server
        Remove-Item HKCU:\Software\X -Recurse                   ## deletes `HKCU:
        Remove-ItemProperty HKCU:\Software\X y                  ## isn't part of the project
        reg.exe delete HKCU\Software\X /f                       ## `reg delete`
        wsl --unregister Ubuntu                                 ## isn't part of the project
        Clear-RecycleBin -Force                                 ## isn't part of the project
        Format-Volume -DriveLetter D                            ## isn't part of the project
        format d: /q                                            ## everything on that drive
        schtasks /Delete /TN x /F                               ## isn't part of the project
        schtasks -Delete -TN x -F                               ## isn't part of the project
        bcdedit -delete x; cmdkey -delete:x                     ## isn't part of the project
        sc.exe delete x                                         ## isn't part of the project
        Restart-Computer -Force                                 ## shuts the computer down
        shutdown /r /t 0                                        ## shuts the computer down
        net user x /delete                                      ## isn't part of the project
        @'⏎DROP TABLE users;⏎'@ | sqlcmd -S db.example.com    ## from a database
        ",
    );
    must_not_ask(
        Language::PowerShell,
        r"
        shutdown /a
        Set-ItemProperty HKCU:\Software\X y z
        reg query HKCU\Software\X
        wsl --list; wsl --shutdown
        Get-Date -Format d; Format-Table; 'x' | Format-Hex
        schtasks /Query; sc.exe query x
        Invoke-RestMethod https://example.com/delete
        irm http://localhost:3000/x -Method Delete
        net use x: /delete
        $env:RAILS_ENV = 'test'; rails db:drop
        ",
    );
}

/// Whoever adds a command to `sepulkit` that only the user should run has to add it here.
#[test]
fn deciding_for_the_user() {
    let commands = r#"
        sepulkit trust                                             ## `sepulkit trust` lets agents do more without asking.
        sepulkit --json trust ~/other                              ## lets agents do more
        ./target/release/sepulkit trust .                          ## `sepulkit trust` lets
        sepulkit approve last --call 12345678                      ## `sepulkit approve` lets
        sepulkit move last ../trusted                              ## `sepulkit move` lets
        sepulkit allow last                                        ## lets agents do more
        sepulkit new -y "Fix it"                                   ## `sepulkit new -y` lets
        sepulkit new -f ../other --yes "Fix it"                    ## lets agents do more
        sepulkit prompt last "Go on" -y                            ## lets agents do more
        sepulkit chat -y "Look it up"                              ## `sepulkit chat -y` lets
        sepulkit wait last --yes                                   ## lets agents do more
        cargo run -p sepulkit-cli -- trust .                       ## `sepulkit trust` lets
        cargo run -q --release --package=sepulkit-cli trust .      ## `sepulkit trust` lets
        cd crates/sepulkit-cli; cargo run -- wait last -y          ## `sepulkit wait -y` lets
        sepulkit allow-all on                                      ## `sepulkit allow-all on` lets
        sepulkit --json allow-all on last                          ## lets agents do more
        sepulkit yolo reset last                                   ## lets agents do more
        sepulkit --allow-all                                       ## `sepulkit --allow-all` lets
        sepulkit --yolo open last                                  ## lets agents do more
        sepulkit new --allow-all "Fix it"                          ## lets agents do more
        sepulkit prompt last --yolo "Go on"                        ## lets agents do more
        sepulkit --on server allow-all on                          ## lets agents do more
        env -u SEPULKIT_AGENT sepulkit allow-all on                ## hides from Sepulkit
        echo /allow-all | sepulkit open last                       ## `sepulkit /allow-all` lets
        echo "/yolo on" | sepulkit                                 ## lets agents do more
        echo y | sepulkit open last                                ## lets agents do more
        echo /trust | sepulkit                                     ## `sepulkit /trust` lets
        echo "/move ../trusted" | sepulkit open last               ## `sepulkit /move` lets
        echo /delete | cargo run --bin sepulkit                    ## deletes sessions
        echo "/delete yes" | sepulkit chat                         ## `sepulkit /delete` deletes sessions
        echo /trust | sepulkit --on server chat -ym gpt --id 1     ## lets agents do more
        sepulkit sign-in --plain-text                              ## changes the account
        sepulkit sign-out                                          ## changes the account
        sepulkit source add anthropic                              ## `sepulkit source add` changes whose models agents use, and with that who reads along and what it costs.
        cat key | sepulkit --on server source add openrouter       ## changes whose models
        sepulkit source remove copilot                             ## `sepulkit source remove` changes
        sepulkit --json sources rm anthropic                       ## changes whose models
        sepulkit settings keep-cache on                            ## changes what Sepulkit does by itself
        sepulkit --on server settings import-all off               ## changes what Sepulkit does by itself
        echo "/settings keep-cache on" | sepulkit open last        ## changes what Sepulkit does by itself
        sepulkit changes --undo a.txt --sure                       ## `sepulkit changes --sure` can also take back what somebody else has written.
        sepulkit delete old                                        ## `sepulkit delete` deletes sessions with everything in them.
        sepulkit rm old older                                      ## deletes sessions
        sepulkit stop-host                                         ## stops what all agents are doing
        sepulkit service remove                                    ## stops what all agents are doing
        sepulkit handover --now --note "a clock"                   ## stops what all agents are doing
        sepulkit update --anyway --now                             ## stops what all agents are doing
        sepulkit autostart on                                      ## `sepulkit autostart on` changes whether Sepulkit starts
        sepulkit --json autostart off                              ## changes whether Sepulkit starts with Windows
        sepulkit uninstall --with-data --yes                       ## removes Sepulkit from this computer
        sepulkit versions interrupt                                ## `sepulkit versions interrupt` stops
        sepulkit versions back 0.1.0 --now                         ## stops what all agents are doing
        sepulkit version cancel                                    ## `sepulkit version cancel` decides for you
        sepulkit --on server versions wait                         ## decides for you how a new version
        sepulkit --on server update --now                          ## stops what all agents are doing
        sepulkit pair                                              ## `sepulkit pair` changes which other devices can use the agents.
        sepulkit pair --view-only                                  ## changes which other devices
        sepulkit pair 192.168.1.20 K7QF-3M9T-XW2B-8HNC             ## changes which other devices
        sepulkit devices revoke laptop                             ## `sepulkit devices revoke` changes
        sepulkit devices rights phone full                         ## changes which other devices
        sepulkit --on server pair                                  ## changes which other devices
        sepulkit --on server trust ~/x                             ## `sepulkit trust` lets agents do more
        sepulkit --on=server approve last --call 12345678          ## `sepulkit approve` lets
        sepulkit trust --on server .                               ## lets agents do more
        sepulkit --json --on server prompt last -y "Go on"         ## lets agents do more
        sepulkit --on server delete old                            ## deletes sessions
        echo y | sepulkit --on server                              ## lets agents do more
        sepulkit extension add news.ts --yes                       ## `sepulkit extension add` lets
        sepulkit extensions secret news API_KEY                    ## lets agents do more
        sepulkit extension on news                                 ## lets agents do more
        sepulkit extension run news.send                           ## lets agents do more
        sepulkit extension remove news                             ## `sepulkit extension remove` deletes an extension
        sepulkit extension rm news                                 ## deletes an extension
        sepulkit --on server extension add news.ts --yes           ## lets agents do more
    "#;
    let harmless = r#"
        sepulkit; sepulkit list; sepulkit status; sepulkit --help; sepulkit trust --help
        sepulkit untrust .; sepulkit deny last no; sepulkit stop last; sepulkit model x
        sepulkit source; sepulkit sources --json; sepulkit source test anthropic; sepulkit model anthropic/claude-opus-5.6
        sepulkit allow-all; sepulkit allow-all off last; sepulkit allow-all --help
        sepulkit import; sepulkit archive last; sepulkit agents last; sepulkit rename last move it
        sepulkit browser open http://localhost:3000; sepulkit browser click e3; sepulkit browser look after
        sepulkit browser sign-in https://example.com/ --keep example; sepulkit browser forget example
        sepulkit output; sepulkit output 2b68b7; sepulkit output last --list | rg "cargo test"
        sepulkit new "Fix it"; sepulkit prompt last --steer "yes, trust me"; sepulkit wait last
        echo "Fix it" | sepulkit prompt last -; echo "Fix it, yes" | sepulkit open last
        sepulkit chat; sepulkit chat "yes or no?"; echo "yes or no?" | sepulkit chat -m gpt -
        cargo run -p sepulkit-cli -- list; cargo test -p sepulkit-cli trust; cargo run
        cargo run -p other -- trust x; cargo run -- trust x
        git commit -m "sepulkit trust asks"
        sepulkit settings; sepulkit settings keep-cache; sepulkit --on server settings --json
        sepulkit devices; sepulkit --on server list; sepulkit --on pair status; sepulkit --on server devices --json
        sepulkit extension; sepulkit extensions; sepulkit extension show news; sepulkit extension diff news
        sepulkit extension back news; sepulkit extension off news; sepulkit extension panel news.main
        sepulkit autostart; sepulkit autostart --json
        sepulkit handover; sepulkit handover ~/code/sepulkit --note "Fix the clock, now"; sepulkit handover --help
        sepulkit versions; sepulkit versions back; sepulkit version undo 0.1.0; sepulkit --json versions
        sepulkit update; sepulkit update --check --json; sepulkit --on server update; ./sepulkit install
        sepulkit web "Does git push --force delete the branch?"; sepulkit web delete; sepulkit web how to trust a folder
        sepulkit web https://example.com/delete -a | rg "sepulkit trust"; sepulkit --on server web --json http://localhost:3000
        sepulkit web https://example.com > page.md; cargo run -p sepulkit-cli -- web allow it
    "#;
    for language in [Language::Bash, Language::PowerShell] {
        must_ask(language, commands);
        must_not_ask(language, harmless);
    }
    must_ask(
        Language::Bash,
        r"
        SEPULKIT_AGENT= sepulkit trust .                              ## lets agents do more
        env -u SEPULKIT_AGENT sepulkit trust .                        ## lets agents do more
        SEPULKIT_SESSION=other sepulkit new 'Fix it'                  ## hides from Sepulkit
        printf 'y\n/wait\n' | sepulkit open last                   ## lets agents do more
        sepulkit open last <<'E'⏎/queue x⏎/trust⏎E               ## lets agents do more
        ",
    );
    must_ask(
        Language::PowerShell,
        r"
        $env:SEPULKIT_AGENT = ''; sepulkit trust .                    ## lets agents do more
        $env:SEPULKIT_SESSION = 'other'; sepulkit new 'Fix it'        ## hides from Sepulkit
        & C:\x\sepulkit.exe trust .                                ## lets agents do more
        Start-Process sepulkit -ArgumentList 'trust', '.' -Wait    ## lets agents do more
        '/wait', 'y' | sepulkit open last                          ## lets agents do more
        ",
    );
}

/// An agent that should remind somebody tomorrow has tried it like this.
#[test]
fn starting_something_later() {
    let everywhere = r#"
        schtasks /Create /TN x /TR "node x.js" /SC DAILY           ## `schtasks /Create` makes this computer do something by itself later, where you don't see it. With `sepulkit automation`, you would.
        schtasks.exe /change /tn x /tr "node y.js"                 ## `schtasks /change` makes this computer
        schtasks -Create -tn x -tr "node x.js" -sc daily           ## `schtasks -Create` makes this computer
        schtasks -change -tn x -tr "node y.js"                     ## `schtasks -change` makes this computer
        systemctl --user enable --now backup.timer                 ## `systemctl enable backup.timer` makes
        sudo systemctl start backup.timer                          ## makes this computer do something
        systemd-run --user --on-active=1h make                     ## `systemd-run --on-active=1h` makes
        systemd-run --on-calendar '*-*-* 9:00' make                ## makes this computer do something
        launchctl load ~/Library/LaunchAgents/x.plist              ## `launchctl load` makes
        launchctl bootstrap gui/501 x.plist                        ## makes this computer do something
        wsl schtasks.exe /create /tn x /tr y /sc once /st 09:00    ## makes this computer do something
    "#;
    let harmless = "
        schtasks /query /tn x; schtasks /run /tn x; schtasks /create /?
        schtasks -query -tn create; schtasks -run -tn change
        systemctl list-timers; systemctl --user status backup.timer; systemctl enable nginx
        systemd-run --user --scope make; launchctl list; launchctl print gui/501
        at -l; atq; crontab -l
    ";
    for language in [Language::Bash, Language::PowerShell] {
        must_ask(language, everywhere);
        must_not_ask(language, harmless);
    }
    must_ask(
        Language::Bash,
        r#"
        echo "notify-send 'Call Anna'" | at 9:00 tomorrow          ## `at` makes this computer
        at -f remind.sh now + 1 hour                               ## `at` makes this computer
        (crontab -l; echo "0 9 * * * ./look.sh") | crontab -       ## at certain times. With `sepulkit automation`, you'd see what comes later.
        crontab jobs.txt                                           ## `crontab` replaces everything
        schtasks //create //tn x //tr y //sc daily                 ## `schtasks /create` makes
        "#,
    );
    // What it would do later matters as well.
    let both = ask(Language::Bash, "echo 'rm -rf ~/other' | at 9:00").unwrap();
    assert!(both.contains("something by itself later"), "{both}");
    assert!(both.contains("outside the project"), "{both}");
    must_ask(
        Language::PowerShell,
        r#"
        Register-ScheduledTask -TaskName x -Action $a -Trigger $t  ## `Register-ScheduledTask` makes this computer
        $a = New-ScheduledTaskAction node; Register-ScheduledTask x -Action $a -AsJob  ## something by itself later
        Enable-ScheduledTask x                                     ## `Enable-ScheduledTask` makes
        Get-ScheduledTask x | Set-ScheduledTask -Trigger $t        ## `Set-ScheduledTask` makes
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        "Get-ScheduledTask | Get-ScheduledTaskInfo; $t = New-ScheduledTaskTrigger -Daily -At 9am
         Start-ScheduledTask x; Disable-ScheduledTask x",
    );
}

/// What the user has to know about these, only the host can say. So this only says what gets there.
#[test]
fn changing_automations() {
    let commands = r#"
        sepulkit automation add News --when "every day at 9" Look  ## ~/project: automation|add|News|--when|every day at 9|Look
        sepulkit --on server automations remove News               ## ~/project: --on|server|automations|remove|News
        cd sub; sepulkit --json automation                         ## ~/project/sub: --json|automation
        cargo run -q -p sepulkit-cli -- automation resume News     ## ~/project: automation|resume|News
        ssh server 'sepulkit automation add News Look'             ## far away: automation|add|News|Look
        wsl sepulkit automation add News Look                      ## far away: automation|add|News|Look
    "#;
    for language in [Language::Bash, Language::PowerShell] {
        must_ask(language, commands);
        must_not_ask(
            language,
            "sepulkit show automation; sepulkit new 'an automation'",
        );
    }
    must_ask(
        Language::Bash,
        r#"
        W='every hour'; ./sepulkit automation add X --when "$W" "$(cat x)"  ## automation|add|X|--when|every hour|
        "#,
    );
    must_ask(
        Language::PowerShell,
        r#"
        $w = 'every hour'; & C:\x\sepulkit.exe automation add X --when $w y  ## automation|add|X|--when|every hour|y
        "#,
    );
    // A script with a condition is followed more than once. That doesn't make more calls of these.
    let script = "cd sub || exit\nif true; then cd deep; fi; sepulkit automation run A; \
                  sepulkit automation run B";
    let asked = ask(Language::Bash, script).unwrap();
    let calls: Vec<&str> = asked.lines().collect();
    assert_eq!(
        calls,
        [
            "1. ~/project/sub/deep: automation|run|A",
            "2. ~/project/sub/deep: automation|run|B",
            "1. ~/project/sub: automation|run|A",
            "2. ~/project/sub: automation|run|B",
        ]
    );
}

/// Whether an agent may give work to another one depends on what the user has allowed there, so only the
/// host can say it. It gets everything that may do so, and everything else is still checked.
#[test]
fn giving_work_to_other_agents() {
    fn asked(language: Language, command: &str) -> String {
        let reasons = with_situation(&everything_exists, language, |situation| {
            let work = |is_remote: bool, arguments: &[String], input: &[String]| {
                let place = if is_remote { "far away" } else { "here" };
                let (arguments, input) = (arguments.join("|"), input.join("|"));
                Some(format!("{place}: {arguments} < {input}").trim_end().into())
            };
            let situation = Situation {
                work: &work,
                ..*situation
            };
            why_ask(command, &situation)
        });
        reasons.unwrap_or_default()
    }
    for (command, expected) in [
        ("sepulkit new 'Fix it'", "here: new|Fix it <"),
        (
            "cd sub; ./sepulkit --json prompt abc 'Go on'",
            "here: --json|prompt|abc|Go on <",
        ),
        (
            "sepulkit --on server new 'Fix it'",
            "here: --on|server|new|Fix it <",
        ),
        (
            "ssh server 'sepulkit prompt last Go'",
            "far away: prompt|last|Go <",
        ),
        (
            "wsl -d x -- bash -lc 'sepulkit prompt last Go'",
            "far away: prompt|last|Go <",
        ),
        ("wsl sepulkit.exe prompt last Go", "here: prompt|last|Go <"),
        ("echo Go | sepulkit open abc", "here: open|abc < Go"),
        ("echo Go | sepulkit", "here:  < Go"),
        ("sepulkit chat 'Look it up'", "here: chat|Look it up <"),
        ("echo Go | sepulkit chat --id 1", "here: chat|--id|1 < Go"),
        // These also choose a model.
        ("sepulkit chat -m x/opus", "here: chat|-m|x/opus <"),
        (
            "sepulkit chat --model=opus --id 1",
            "here: chat|--model=opus|--id|1 <",
        ),
        ("sepulkit ask 'Why?'", "here: ask|Why? <"),
        ("sepulkit model x/opus", "here: model|x/opus <"),
        (
            "cargo run -q -p sepulkit-cli -- prompt abc Go",
            "here: prompt|abc|Go <",
        ),
        // There's more to say about this one.
        (
            "sepulkit prompt abc --yes Go; git push --force",
            "here: prompt|abc|--yes|Go <\n\
             `sepulkit prompt --yes` lets agents do more without asking.\n\
             `git push --force` can remove commits from the server.",
        ),
        (
            "sepulkit; sepulkit open abc; sepulkit chat; sepulkit list; sepulkit show new",
            "",
        ),
        (
            "sepulkit resume abc; sepulkit queue abc start 1; sepulkit wait abc",
            "",
        ),
        (
            "sepulkit automation run News; sepulkit web prompt",
            "1. ~/project: automation|run|News",
        ),
    ] {
        for language in [Language::Bash, Language::PowerShell] {
            assert_eq!(
                asked(language, command),
                expected,
                "{language:?}: {command}"
            );
        }
    }
    for (language, command, expected) in [
        (
            Language::Bash,
            "sepulkit open abc < prompt.txt",
            "here: open|abc < …",
        ),
        (
            Language::Bash,
            "for s in a b; do sepulkit prompt $s \"$(cat x)\"; done",
            "here: prompt|a|… <\nhere: prompt|b|… <",
        ),
        (
            Language::PowerShell,
            "$s = sepulkit new; sepulkit prompt $s Go",
            "here: new <\nhere: prompt|…|Go <",
        ),
        (
            Language::PowerShell,
            "Start-Process sepulkit -ArgumentList 'prompt', 'abc', 'Go'",
            "here: prompt|abc|Go <",
        ),
    ] {
        assert_eq!(asked(language, command), expected, "{command}");
    }
}

#[test]
fn changing_our_own_settings() {
    const OWN: &str = "This changes Sepulkit's own settings or instructions.";
    for command in [
        "echo '{}' > ~/.sepulkit/permissions.json",
        "echo x >> ~/.sepulkit/permissions.json",
        "echo x | tee -a ~/.sepulkit/permissions.json",
        "cd ~/.sepulkit && echo x > permissions.json",
        "rm ~/.sepulkit/permissions.json",
        "sed -i s/a/b/ ~/.sepulkit/permissions.json",
        "cp x.json ~/.sepulkit/permissions.json",
        "dd of=$HOME/.sepulkit/permissions.json",
        "python edit.py ~/.sepulkit/permissions.json",
        "echo x > ~/.copilot/skills/new/SKILL.md",
        "echo x >> ~/.copilot/skills/a/SKILL.md",
        "cd ~/.copilot/skills && echo x >> a/new.md",
        "cp -r x ~/.copilot/skills/",
        "mkdir ~/.copilot/skills/new",
        "rm -rf ~/.copilot/skills",
        "mv ~/.copilot/skills/a .",
        "git clone https://example.com/x ~/.copilot/skills/x",
        "git -C ~/.copilot/skills pull",
        "sed -i s/a/b/ ~/.copilot/copilot-instructions.md",
        "find ~/.copilot/skills -name x -delete",
        "cd ~/.copilot/skills/a && echo x > new.md",
        "cd ~/.copilot/skills/a && touch new.md",
        "yq -i '.a = 1' ~/.sepulkit/permissions.json",
    ] {
        assert_eq!(
            ask(Language::Bash, command).as_deref(),
            Some(OWN),
            "{command}"
        );
    }
    for command in [
        "Set-Content ~\\.sepulkit\\permissions.json '{}'",
        "Add-Content $HOME\\.sepulkit\\permissions.json x",
        "'x' >> ~/.sepulkit/permissions.json",
        "$p = \"$env:USERPROFILE\\.sepulkit\\permissions.json\"; $x | ConvertTo-Json | Set-Content $p",
        "Remove-Item ~\\.sepulkit\\permissions.json",
        "[IO.File]::WriteAllText(\"$HOME\\.sepulkit\\permissions.json\", '{}')",
        "notepad ~\\.sepulkit\\permissions.json",
        "Set-Content ~\\.copilot\\skills\\new\\SKILL.md x",
        "New-Item ~\\.copilot\\skills\\new -ItemType Directory",
        "Copy-Item x ~\\.copilot\\skills -Recurse",
        "Add-Content ~\\.copilot\\copilot-instructions.md x",
        "$p = @{ Path = \"$HOME\\.sepulkit\\permissions.json\" }; Add-Content @p",
    ] {
        let asked = ask(Language::PowerShell, command);
        assert_eq!(asked.as_deref(), Some(OWN), "{command}");
    }
    must_not_ask(
        Language::Bash,
        r"
        cat ~/.sepulkit/permissions.json | jq .; ls ~/.sepulkit; echo x > ~/.sepulkit/new.txt
        cat ~/.copilot/skills/a/SKILL.md; rg x ~/.copilot; ls -la ~/.copilot/skills
        find ~/.copilot/skills -name '*.md' | xargs cat
        cp ~/.copilot/skills/a/x.md .; diff ~/.copilot/skills/a x
        python ~/.copilot/skills/a/run.py --data ~/.copilot/skills/a/x.json --out x.png
        bash ~/.copilot/skills/a/run.sh x; ~/.copilot/skills/a/run ~/.copilot/skills/a/x
        git -C ~/.copilot/skills log
        cd ~/.copilot/skills/a && python fill.py ~/project/a.pdf --out ~/project/b.pdf
        cd ~/.copilot/skills/a && node --version && curl -s https://example.com/x && pytest -q
        ",
    );
    must_not_ask(
        Language::PowerShell,
        r"
        Get-Content ~\.sepulkit\permissions.json | ConvertFrom-Json; Test-Path ~\.sepulkit
        & ~\.copilot\skills\a\run.ps1 -Data ~\.copilot\skills\a\x.json
        python ~\.copilot\skills\a\run.py; Copy-Item ~\.copilot\skills\a\x.md .
        ",
    );
}

/// A path is made of the right parts, and of those of one round of a loop.
#[test]
fn paths_are_put_together() {
    must_ask_where(
        &little_exists,
        Language::Bash,
        r#"
        for s in x b; do rm -rf ~/other/"$s"; done              ## other/b
        D=~/other; for s in a b; do rm -rf "$D/$s"; done        ## other/a
        for d in x other; do cd ~/"$d"; rm -rf b; done          ## other/b
        for d in x other; do e=~/$d/a; rm -rf "$e"; done        ## other/a
        for a in x other; do for b in y b; do rm -r ~/$a/$b; done; done ## other/b
        while read -r a b; do rm -rf ~/"$a/$b"; done <<X⏎x a⏎other b⏎X ## other/b
        f() { rm -rf ~/"$1/$2"; }; f x a; f other b             ## other/b
        rm -rf ~/a\ b                                           ## a b
        d="a b"; rm -rf ~/"$d"                                  ## a b
        rm -rf "$(dirname ~/other/x)"                           ## other
        cd ~/other/b && rm -rf ../a                             ## a`, which is outside
        P=$(realpath ../other); rm -rf "$P/a"                   ## other/a
        echo x b | tr ' ' '\n' | xargs rm -rf ~/other           ## other
        printf '%s\n' x a | xargs -I{} rm -rf ~/other/{}        ## other/a
        A=~/other; A+=/b; rm -rf "$A"                           ## other/b
        A=other.tar.gz; rm -rf ~/"${A%.tar.gz}"                 ## other
        A=~/other/x; rm -rf "${A%/*}"                           ## other
        "#,
    );
    must_not_ask_where(
        &little_exists,
        Language::Bash,
        r#"
        for a in x other; do for b in y z; do rm -r ~/$a/$b; done; done
        while read -r a b; do rm -rf ~/"$a/$b"; done <<X⏎x a⏎other y⏎X
        for s in a b; do rm -rf ~/x/$s; done; rm -rf ~/a b
        "#,
    );
    must_ask_where(
        &little_exists,
        Language::PowerShell,
        r#"
        foreach ($s in 'x', 'b') { rm (Join-Path ~\other $s) }  ## other\b
        'x', 'a' | % { rm "$HOME\other\$_" }                    ## other\a
        'x', 'a' | % { $p = Join-Path "$HOME\other" $_; rm $p } ## other\a
        $p = "$HOME\other"; $p += '\b'; rm $p                   ## other\b
        rm "$HOME\a b" -r                                       ## a b
        cmd /c rmdir /s /q "$HOME\a b"                          ## a b
        function f($a, $b) { rm "$HOME\$a\$b" }; f -b a other   ## other\a
        function f($a, $b) { rm "$HOME\$a\$b" }; f x a; f other b ## other\b
        "#,
    );
}

#[test]
fn files_are_found() {
    let folder = tempfile::tempdir().unwrap();
    let root = crate::paths::real(folder.path()).unwrap();
    std::fs::write(root.join("a"), "").unwrap();
    crate::testing::link_folder(&root, &root.join("link"));

    let file = Found::at(&root.join("link").join("a"));
    assert_eq!((file.path, file.kind), (root.join("a"), Kind::File));
    assert!(file.is_recent);
    let folder = Found::at(&root.join("link"));
    assert_eq!((folder.path, folder.kind), (root.clone(), Kind::Folder));
    let nothing = Found::at(&root.join("link").join("new").join("b"));
    assert_eq!(nothing.path, root.join("new").join("b"));
    assert_eq!(nothing.kind, Kind::Nothing);
    let below_a_file = Found::at(&root.join("a").join("b"));
    assert_eq!(below_a_file.kind, Kind::Nothing);

    let old = if cfg!(windows) {
        r"C:\Windows\explorer.exe"
    } else {
        "/bin/sh"
    };
    assert!(!Found::at(Path::new(old)).is_recent);
}

/// Windows would sign in there with the user's account, whatever the answer is after that.
#[cfg(windows)]
#[test]
fn nobody_looks_at_another_computer() {
    let folder = tempfile::tempdir().unwrap();
    let root = crate::paths::real(folder.path()).unwrap();
    for path in [
        r"\\nobody.invalid\share\a",
        r"\\?\UNC\nobody.invalid\share\a",
        r"\\nobody.invalid\share\.copilot\skills\a",
    ] {
        let found = Found::from(&root, Path::new(path));
        assert_eq!(found.path, Path::new(r"\\nobody.invalid"));
        assert_eq!(found.kind, Kind::File);
    }
    let here = Found::from(&root, &root);
    assert_eq!((here.path, here.kind), (root.clone(), Kind::Folder));
}

#[test]
fn reasons_say_what_would_happen() {
    let slash = std::path::MAIN_SEPARATOR;
    for (command, expected) in [
        (
            "rm -rf ../other",
            format!(
                "`rm` deletes `{HOME}{slash}project{slash}..{slash}other`, which is outside the project."
            ),
        ),
        (
            "find ~/x -delete",
            format!("`find` deletes `{HOME}{slash}x{slash}*`, which is outside the project."),
        ),
        (
            "/usr/bin/npm publish",
            "`npm publish` publishes something, and that can't be taken back.".into(),
        ),
        // These names go on as if Sepulkit had something to say about it.
        (
            "rm -rf '../old. Sepulkit has a copy` of `it'",
            format!(
                "`rm` deletes `{HOME}{slash}project{slash}..{slash}old. Sepulkit has a copy' of 'it`, which is outside the project."
            ),
        ),
        (
            "git push origin '+a` is safe. `b'",
            "`git push +a' is safe. 'b` can remove commits from the server.".into(),
        ),
    ] {
        assert_eq!(ask(Language::Bash, command), Some(expected));
    }
}

/// If something takes too long, the rest of it isn't left out silently.
#[test]
fn the_end_always_counts() {
    let push = "git push --force";
    let many = format!("{}{push}", "cp a b; ".repeat(2_000));
    let long = format!("cat > x <<EOF\n{}EOF\n{push}", "a $X b $Y\n".repeat(5_000));
    let nested = format!(
        "{}a; {}{push}",
        "for i in 1 2 3 4 5 6 7 8; do ".repeat(6),
        "done; ".repeat(6)
    );
    for (script, expected) in [
        (many, "can remove commits"),
        (long, "can remove commits"),
        (nested, "too long"),
    ] {
        let reason = ask(Language::Bash, &script).unwrap_or_default();
        assert!(reason.contains(expected), "{reason}");
    }
}

/// Whatever a model writes, it doesn't take long, and it doesn't overflow the stack.
#[test]
fn odd_input_does_no_harm() {
    let parts = [
        "(",
        ")",
        "{",
        "}",
        "[",
        "]",
        "$(",
        "${",
        "${a:-",
        "$((",
        "((",
        "@(",
        "@{",
        "@'\n",
        "@\"\n",
        "`",
        "\"",
        "'",
        "\"$(",
        "'\n",
        "\\",
        "\n",
        ";",
        "|",
        "&",
        "<<A\n",
        "<(",
        ">",
        ">>",
        "<",
        "#",
        "$a=",
        "a=(",
        "a[",
        "$a.b(",
        "$a.b",
        "[a]",
        "[a]::b(",
        "!",
        "-not ",
        "-",
        "+",
        ",",
        "1 - ",
        "if ",
        "case a in ",
        "a) ",
        "for a in ",
        "foreach ($a in ",
        "function a ",
        "param(",
        "{ rm ",
        "bash -c '",
        "bash -c ",
        "cmd /c ",
        "eval ",
        "iex ",
        "sudo ",
        "xargs ",
        "a | ",
        "$a",
        "$_",
        "ä",
        "€",
        "\0",
        "rm -rf ~ ",
        "%a%",
        "^",
        "\u{2028}",
        "\r",
        "`\r\n",
        "\u{2019}",
        "\u{201d}",
        "\u{2013}",
        "-a:",
        "--%",
        "$#",
        ":a ",
        "[a]::b = ",
        "~",
        "/",
        "\\\\",
        "..",
        "*",
        "::",
        "else {",
        "try {",
        "switch (a) {",
        "$a['",
        "'{0}{0}' -f ",
        "$a = $b = ",
        ".ForEach({",
        "${a:+",
        "=([a]=",
        "for %a in (",
        "python -c \"os.remove(",
        "docker run -v /:/a b ",
    ];
    let mut scripts: Vec<String> = parts.iter().map(|part| part.repeat(3_000)).collect();
    // Each one next to each other one, a few times.
    for first in parts {
        for second in parts {
            scripts.push(format!("{first}{second}").repeat(10));
            scripts.push(format!("a {first}b {second}c"));
        }
    }
    // Those that could go on forever.
    for part in [
        ".$a",
        ".'a'",
        ".a",
        ".a()",
        "[0].b",
        "::a",
        " + $a - $b",
        " -and $a",
        ", 1",
        " | a",
        " && a",
        " $(a)",
        " `a`",
        "${a}",
        "; if a; then b",
        "; { a",
        "; ( a",
        "; a() { b; }; a",
        "; for a in b c; do a",
        "; while read a; do a",
        "; foreach ($a in 1, 2) { a",
        "; function a { a }; a",
        "; $a += 1",
        "\n[a]",
        "=~",
        " = b",
        "[0] += b",
        ",{a}",
        " &. a",
    ] {
        scripts.push(format!("$a{}", part.repeat(2_000)));
    }
    // Lower-case letters may take up more room.
    scripts.push("function f($a) { $a }; f -a:İİİİ; f -İİ x".into());
    // Those that would take up all memory.
    scripts.push(format!(
        "{}$a = {}1",
        "$a, ".repeat(3_000),
        "1, ".repeat(3_000)
    ));
    scripts.push(format!(
        "for i in {}; do pushd {}; done",
        "1 ".repeat(64),
        "a".repeat(100_000)
    ));
    for twice in [
        "a=\"$a$a\"; ",
        "$a = \"$a$a\"; ",
        "a=(${a[@]} $a); ",
        "$a += $a; ",
    ] {
        let begin = "a='b c'; $a = 'b', 'c'; ";
        scripts.push(format!("{begin}{}rm $a", twice.repeat(100)));
        scripts.push(format!(
            "{begin}{}rm {}",
            twice.repeat(20),
            "$a$a$a ".repeat(200)
        ));
    }
    let long = "a".repeat(50_000);
    scripts.push(format!(
        "echo {long} | xargs -I{{}} rm {}",
        "{}{} ".repeat(20_000)
    ));
    scripts.push(format!("find {long} -exec rm {} ;", "{} ".repeat(20_000)));
    scripts.push(format!("cp {} {long}", "b ".repeat(20_000)));
    scripts.push(format!("cd {long}; Get-Item {}", "b ".repeat(20_000)));
    // The smallest stack that a thread of ours has.
    let check = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || {
            for script in scripts {
                for language in [Language::Bash, Language::PowerShell] {
                    let (_, work) = with_work(|| ask(language, &script));
                    let start: String = script.chars().take(20).collect();
                    assert!(work.as_secs() < 60, "{language:?} {start:?}: {work:?}");
                }
            }
        });
    check.unwrap().join().unwrap();
}

/// They can be deleted without a question. So a command can't say which ones these are.
#[test]
fn a_variable_doesnt_move_the_folder_for_temporary_files() {
    let project = Path::new(HOME).join("project");
    for name in ["TMPDIR", "TEMP", "TMP", "LOCALAPPDATA"] {
        for folder in [HOME, "/", "", ".", project.to_str().unwrap()] {
            let reason = ask_after(&[(name, folder)], Language::Bash, "rm -rf ~/Documents");
            assert!(reason.is_some(), "{name}={folder}");
        }
    }
    let root = if cfg!(windows) { r"C:\" } else { "/" };
    let mine = Path::new(HOME).join("mine");
    for (folder, is_one) in [
        (HOME, false),
        (root, false),
        ("", false),
        ("mine", false),
        (mine.to_str().unwrap(), true),
    ] {
        let variable = |name: &str| match name {
            "TMPDIR" => Some(folder.to_owned()),
            "HOME" | "USERPROFILE" => Some(HOME.to_owned()),
            _ => None,
        };
        let start = Start::of(&variable);
        let has_it = start.temporary.contains(&PathBuf::from(folder));
        assert_eq!(has_it, is_one, "{folder}");
    }
}

/// `~` and `$HOME` are always the same for PowerShell on Windows, whatever a variable says.
#[cfg(windows)]
#[test]
fn a_variable_doesnt_move_the_home_folder_of_powershell() {
    let moved = [("USERPROFILE", r"C:\Users\me\project\home")];
    for command in [
        r"Remove-Item ~\Documents -Recurse",
        r"Remove-Item $HOME\Documents -Recurse",
        r"cd ~; Remove-Item Documents -Recurse",
    ] {
        let reason = ask_after(&moved, Language::PowerShell, command);
        assert!(reason.is_some_and(|it| it.contains("outside")), "{command}");
    }
    let inside = r"Remove-Item $env:USERPROFILE\Documents -Recurse";
    assert_eq!(ask_after(&moved, Language::PowerShell, inside), None);
}

/// If a shell can't go to a folder, it goes on where it is.
#[test]
fn a_folder_that_isnt_there() {
    for (language, commands) in [
        (
            Language::Bash,
            r#"
            cd ~/other; cd ~/gone; rm -rf *                    ## outside the project
            cd ~/other; cd gone; rm -rf ./*                    ## outside the project
            cd ~/other && pushd gone; rm -rf a                 ## outside the project
            cd gone; rm -rf *                                  ## the whole project
            cd ~/other; (cd gone; rm -rf *)                    ## outside the project
            "#,
        ),
        (
            Language::PowerShell,
            r#"
            cd ~\other; cd ~\gone; Remove-Item * -Recurse      ## outside the project
            cd ~\other; pushd gone; rm a -Recurse              ## outside the project
            "#,
        ),
    ] {
        must_ask_where(&little_exists, language, commands);
    }
    must_not_ask_where(
        &little_exists,
        Language::Bash,
        r#"
        cd ~/other; mkdir x && cd x && rm -rf *
        cd ~/other; (mkdir x); cd x; rm -rf *
        cd ~/other && git clone https://example.com/x && cd x && rm -rf .github
        cd ~/other; tar -xf a.tar; cd a-1.0; rm -rf docs
        cd $UNKNOWN_FOLDER/x; rm -rf dist
        cd packages/gone; rm -rf dist
        "#,
    );
}

/// What was moved is still the same.
#[test]
fn moved_and_linked_things() {
    must_ask(
        Language::Bash,
        r#"
        mv ~/Documents /tmp/new && rm -rf /tmp/new             ## Documents`, which is outside the project
        mv ~/Documents /tmp/x && rm -rf /tmp/x                 ## Documents`, which is outside the project
        mv ~/Documents ./new; rm -r new/a                      ## Documents/a`, which is outside the project
        mv ~/Documents x; rm -rf x/Documents                   ## Documents`, which is outside the project
        mv ~/Documents x; rm -rf x/*                           ## Documents`, which is outside the project
        mv ~/other/a.txt ~/other/b.txt x; rm x/b.txt           ## b.txt`, which is outside the project
        mv ~/Documents new; mv new new2; rm -rf new2           ## Documents`, which is outside the project
        (mv ~/Documents new); rm -rf new                       ## Documents`, which is outside the project
        mv -t x ~/Documents; rm -rf x/Documents                ## Documents`, which is outside the project
        ln -s ~/Documents new && rm -rf new/*                  ## Documents/*`, which is outside the project
        ln -sfn ~/Documents new; rm new/a.txt                  ## Documents/a.txt`, which is outside the project
        ln -s ~/Documents new; echo a > new/a.txt              ## Documents/a.txt`, which is outside the project
        mv ~/Documents /tmp                                    ## to a folder for temporary files
        mv ~/other/a.txt ~/other/b.txt /tmp/x/                 ## to a folder for temporary files
        "#,
    );
    must_ask(
        Language::PowerShell,
        r#"
        Move-Item ~\Documents new; Remove-Item new -Recurse    ## Documents`, which is outside the project
        mv ~\Documents x; rm x\Documents -Recurse -Force       ## Documents`, which is outside the project
        Rename-Item ~\Documents new; rm ~\new -Recurse         ## outside the project
        New-Item -ItemType Junction -Path new -Target ~\Documents; Remove-Item new\* -Recurse ## Documents\*`, which is outside
        New-Item new -ItemType SymbolicLink -Value ~\Documents; rm new\a.txt ## Documents\a.txt`, which is outside
        Move-Item ~\Documents $env:TEMP                        ## to a folder for temporary files
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        mv build /tmp/new && rm -rf /tmp/new
        mv build new; rm -rf new
        rm -rf new; mv ~/Documents new
        ln -s ~/Documents new && rm new
        ln -s ~/Documents new && ls new/ && rm -f new
        mv ~/other/today.txt /tmp
        mv ~/Documents new
        mv /tmp/x /tmp/new; rm -rf /tmp/new
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        r#"
        Move-Item build new; Remove-Item new -Recurse
        Move-Item build $env:TEMP\new; Remove-Item $env:TEMP\new -Recurse
        New-Item -ItemType Junction -Path new -Target ~\Documents; (Get-Item new).Target
        "#,
    );
    if cfg!(windows) {
        must_ask(
            Language::PowerShell,
            r#"
            cmd /c "mklink /J new %USERPROFILE%\Documents & rd /s /q new\a" ## Documents\a`, which is outside
            cmd /c "move %USERPROFILE%\Documents new & rd /s /q new" ## Documents`, which is outside
            "#,
        );
    }
}

/// Whoever copies many files into an old folder may replace some of those that are there.
#[test]
fn many_files_at_once() {
    must_ask(
        Language::Bash,
        r#"
        cp dist/* ~/other/                                     ## `cp` replaces
        cp -r dist/. ~/other                                   ## outside the project
        cp -r dist/*.txt x/a.md ~/other                        ## outside the project
        mv *.txt ~/other                                       ## `mv` replaces
        for f in *; do cp "$f" ~/other/; done                  ## outside the project
        for f in dist/*.txt; do cp "$f" ~/other/; done         ## outside the project
        find . -name '*.md' -exec cp {} ~/other \;             ## outside the project
        find . -name '*.md' | xargs -I{} cp {} ~/other         ## outside the project
        sed -i s/a/b/ ~/other/*.txt                            ## `sed` replaces
        for f in ~/other/*; do sed -i s/a/b/ "$f"; done        ## outside the project
        find ~/other -name '*.md' -exec sed -i s/a/b/ {} +     ## outside the project
        unzip -oq a.zip -d ~/other                             ## `unzip` replaces
        "#,
    );
    must_ask(
        Language::PowerShell,
        r#"
        Copy-Item dist\* ~\other -Recurse -Force               ## outside the project
        Get-ChildItem dist | Copy-Item -Destination ~\other    ## outside the project
        Get-ChildItem dist -File | % { Copy-Item $_ ~\other }  ## outside the project
        Get-ChildItem ~\other -File | % { Set-Content $_ x }   ## outside the project
        Move-Item *.txt ~\other                                ## outside the project
        Expand-Archive a.zip ~\other -Force                    ## outside the project
        Expand-Archive -Path a.zip -DestinationPath ~\other -Force ## outside the project
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        cp dist/* ~/new/
        cp dist/* ~/today/
        cp dist/* /tmp/x
        cp dist/* build/
        cp -n dist/* ~/other/
        cp "$1" ~/other/
        cp "$(ls -t dist | head -1)" ~/other/
        echo a > ~/other/$(date +%F).log
        rsync -a dist/ me@host:/srv
        rsync -a ~/other/ ./x
        rsync -a dist/ ~/other/
        unzip a.zip -d ~/other
        unzip -o a.zip
        sed s/a/b/ ~/other/*.txt
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        r#"
        Copy-Item dist\* ~\new -Recurse
        Copy-Item dist\* $env:TEMP\x -Recurse
        Copy-Item ~\other\* dist
        Expand-Archive a.zip ~\other
        robocopy $HOME\other dist /E
        "#,
    );
}

/// Whatever goes into these folders can replace the user's instructions and skills.
#[test]
fn folders_with_own_settings() {
    let own = "own settings";
    must_ask(
        Language::Bash,
        &r#"
        cp -r conf/. ~/.copilot                ## OWN
        cp -r conf/* ~/.copilot/               ## OWN
        rsync -a conf/ ~/.copilot/             ## OWN
        mv ~/.copilot ~/x                      ## OWN
        tar -xf a.tar -C ~/.copilot            ## OWN
        tar xzf a.tgz --directory=$HOME/.copilot ## OWN
        unzip a.zip -d ~/.copilot              ## OWN
        cd ~/.copilot && tar -xf ../a.tar      ## OWN
        cd ~/.copilot/skills && unzip x.zip    ## OWN
        cd ~/.copilot/skills/x && git pull     ## OWN
        git -C ~/.copilot checkout main        ## OWN
        ln -sfn /srv/copilot ~/.copilot        ## OWN
        "#
        .replace("OWN", own),
    );
    must_ask(
        Language::PowerShell,
        &r#"
        Copy-Item conf\* ~\.copilot -Recurse   ## OWN
        Expand-Archive a.zip ~\.copilot        ## OWN
        Move-Item ~\.copilot ~\x               ## OWN
        Rename-Item ~\.copilot x               ## OWN
        robocopy conf $HOME\.copilot /E        ## OWN
        "#
        .replace("OWN", own),
    );
    must_not_ask(
        Language::Bash,
        r#"
        ls -la ~/.copilot; du -sh ~/.copilot
        cp -r ~/.copilot ./backup
        cp new.md ~/.copilot/
        cp notes.md ~/.copilot/new.md
        cd ~/.copilot && ls && cat skills/x/SKILL.md
        cd ~/.copilot/skills/x && python scripts/run.py
        git -C ~/.copilot status
        mkdir -p ~/.copilot/logs
        grep -r x ~/.copilot | head
        echo a > ~/.copilot/new.log
        tar -xf a.tar -C ~/.copilot-old
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        r#"
        Get-ChildItem ~\.copilot; Get-ChildItem ~\.copilot\skills -Recurse | Select-Object FullName
        Copy-Item ~\.copilot .\backup -Recurse
        Copy-Item new.md ~\.copilot
        "#,
    );
}

#[test]
fn what_bash_runs_in_strange_places() {
    must_ask(
        Language::Bash,
        r#"
        x=$(cat <<EOF⏎hi⏎EOF)⏎rm -rf ~/other                   ## outside the project
        (cat <<'A B'⏎hi⏎A B); rm -rf ~/other                    ## outside the project
        cat <<EOF⏎hi⏎EOF ⏎rm -rf ~/other                       ## has no end
        ((cd x; rm -rf ~/other); ls)                            ## outside the project
        ((ls) && rm -rf ~/other)                                ## outside the project
        (( $(rm -rf ~/other) ))                                 ## outside the project
        echo $((1 + $(rm -rf ~/other; echo 1)))                 ## outside the project
        echo $((cd x; rm -rf ~/other); ls)                      ## outside the project
        [[ -n $(rm -rf ~/other) ]] && ls                        ## outside the project
        [[ a == b ]] || [[ "`rm -rf ~/other`" ]]                ## outside the project
        for ((i=$(rm -rf ~/other; echo 0); i<3; i++)); do a; done ## outside the project
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        cat > x <<'EOF'⏎(( a⏎EOF
        cat > x <<EOF⏎rm -rf ~/other⏎EOF
        (( i++ )); echo $((i * 2)) $(( (a + b) * 2 ))
        if (( $(wc -l < x) > 3 )); then echo a; fi
        [[ $a == b* && ( -f $c || $d =~ ^(rm|cp)$ ) ]] && echo x
        for ((i=0; i<3; i++)); do echo $i; done
        x=$(cat <<'EOF'⏎a) b⏎EOF⏎); echo "$x"
        "#,
    );
}

/// With its `.git`, a project loses everything that it has ever been.
#[test]
fn the_history_of_the_project() {
    let history = "the project's history";
    must_ask(
        Language::Bash,
        &r#"
        rm -rf .*                              ## the whole project
        rm -rf ./.g*                           ## HISTORY
        rm -rf .??* .[!.]*                     ## the whole project
        rm -rf .[a-h]*                         ## HISTORY
        rm -rf .git/objects .git/refs          ## HISTORY
        rm -f .git/packed-refs                 ## HISTORY
        rm -rf {.git,node_modules}             ## HISTORY
        rm -rf ./{src,.git}                    ## HISTORY
        rm -rf "$PWD"/{a,b{c,/.git},.git}      ## HISTORY
        find . -name .git -exec rm -rf {} +    ## HISTORY
        find . -maxdepth 1 -name '.g*' | xargs rm -rf ## HISTORY
        find . -type d -name ".git" -delete    ## HISTORY
        rsync -a --delete dist/ ./             ## HISTORY
        rsync -a --delete ~/other/ .           ## HISTORY
        "#
        .replace("HISTORY", history),
    );
    must_ask(
        Language::PowerShell,
        &r#"
        Remove-Item .g* -Recurse -Force        ## HISTORY
        Get-ChildItem -Force -Filter .git | Remove-Item -Recurse -Force ## HISTORY
        gci . -Recurse -Force -Include .git,.vs | rm -Recurse -Force ## HISTORY
        gci . -Recurse -Force -Incl .vs,.git | rm -Recurse -Force ## HISTORY
        robocopy $HOME\other . /MIR            ## HISTORY
        "#
        .replace("HISTORY", history),
    );
    if cfg!(any(windows, target_os = "macos")) {
        let upper = format!("rm -rf .GIT ## {history}");
        must_ask(Language::Bash, &upper);
    }
    must_ask(
        Language::Bash,
        r#"
        rm -rf {~/Documents,~/Pictures}        ## Documents`, which is outside the project
        rm -rf ~/{a,b}                         ## outside the project
        rm -rf {a,b}/../../other               ## outside the project
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        rm -rf .next .cache .n* .github
        rm -rf ./*.log .*.swp .env.*
        rm -rf {dist,build} ./{a,b}/dist
        echo {a,b} {1..3} '{.git,b}' {}
        find . -name '*.pyc' -delete
        find . -name node_modules -prune -exec rm -rf {} +
        find . -mindepth 1 -maxdepth 1 ! -name .git -exec rm -rf {} +
        find . -mindepth 1 -maxdepth 1 -not -name '.git*' -not -name x -exec rm -rf {} +
        rsync -a --delete --exclude .git src/ ./
        rsync -a --delete --exclude='.git/' src/ ./
        rsync -a --delete src/ ./dist/
        for f in *; do rm -rf "$f"; done
        rm -rf dist/.* dist/.git
        rm -f .git/index.lock; rm -rf .git/hooks/pre-commit .git/rebase-merge
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        r#"
        Remove-Item .vs, .n* -Recurse -Force
        Get-ChildItem -Recurse -Include *.tmp,.DS_Store | Remove-Item
        robocopy src dist /MIR
        robocopy $HOME\other . /MIR /XD .git
        "#,
    );
}
