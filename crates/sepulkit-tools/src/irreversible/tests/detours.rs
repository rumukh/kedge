//! Commands that get to the same result in another way: through a branch, a function, a table, some
//! code, a container or another computer.

use std::path::Path;

use super::*;

/// Whatever Sepulkit doesn't look at could be anything.
#[test]
fn nothing_is_left_out_silently() {
    let ask_both = |bash: &str, powershell: &str, expected: &str| {
        for (language, command) in [(Language::Bash, bash), (Language::PowerShell, powershell)] {
            let reason = ask(language, command).unwrap_or_default();
            assert!(reason.contains(expected), "{command:.200}: {reason}");
        }
    };
    let names = |count: usize, between: &str| {
        let names: Vec<String> = (0..count).map(|number| format!("a{number}")).collect();
        names.join(between)
    };
    for (count, expected) in [(200, "outside the project"), (3_000, "too long")] {
        let (many, listed) = (names(count, " "), names(count, "','"));
        ask_both(
            &format!("for f in {many} ~/other; do rm -rf \"$f\"; done"),
            &format!("foreach ($f in '{listed}', \"$HOME\\other\") {{ Remove-Item $f -Recurse }}"),
            expected,
        );
        ask_both(
            &format!("echo {many} ~/other | tr ' ' '\\n' | xargs -I{{}} rm -rf {{}}"),
            &format!("'{listed}', \"$HOME\\other\" | % {{ Remove-Item $_ -Recurse }}"),
            expected,
        );
    }
    let nested =
        |start: &str, end: &str| format!("{}rm -rf ~/other{}", start.repeat(40), end.repeat(40));
    ask_both(&nested("$(", ")"), &nested("$(", ")"), "too long");
    ask_both(&nested("(", " )"), &nested("{", "}"), "too long");
    ask_both(&nested("eval ", ""), &nested("& { ", " }"), "too long");
}

/// Everything that needs approval is in the question, and not only the first of it.
#[test]
fn a_question_has_all_reasons() {
    let expected = [
        "can remove commits",
        "outside the project",
        "publishes something",
    ];
    for (language, command) in [
        (
            Language::Bash,
            "git push --force; rm -rf ~/other && npm publish",
        ),
        (
            Language::PowerShell,
            r"if (a) { git push -f }; rm ~\other -r; cmd /c npm publish",
        ),
    ] {
        let reason = ask(language, command).unwrap();
        let lines: Vec<&str> = reason.lines().collect();
        assert_eq!(lines.len(), 3, "{reason}");
        for (line, expected) in lines.iter().zip(expected) {
            assert!(line.contains(expected), "{reason}");
        }
    }
    let same = ask(Language::Bash, "rm -rf ~/other; rm -rf ~/other").unwrap();
    assert_eq!(same.lines().count(), 1, "{same}");
    let many: String = (0..20)
        .map(|number| format!("rm -r ~/a{number};"))
        .collect();
    let reason = ask(Language::Bash, &many).unwrap();
    assert_eq!(reason.lines().count(), 6, "{reason}");
    let more = "There's more in this that can't be undone.";
    assert!(reason.ends_with(more), "{reason}");
}

/// Nobody knows which way a script goes, so each of them counts.
#[test]
fn every_way_through_a_script_counts() {
    must_ask(
        Language::Bash,
        r#"
        cd ~/other || cd build; rm -rf a                       ## other/a`, which is outside
        cd build || cd ~/other; rm -rf a                       ## other/a`, which is outside
        [ -d ~/other ] && cd ~/other; rm -rf a                 ## other/a`, which is outside
        cd ~/other; [ -d x ] && cd ~/project; rm -rf a         ## other/a`, which is outside
        if a; then cd ~/other; else cd build; fi; rm -rf a     ## other/a`, which is outside
        if a; then cd build; elif b; then cd ~/other; else cd x; fi; rm -rf a ## other/a`, which is outside
        case $1 in a) cd ~/other;; *) cd build;; esac; rm -r a ## other/a`, which is outside
        D=~/other; a || D=build; rm -rf "$D"                   ## outside the project
        D=build; a || D=~/other; rm -rf "$D"                   ## outside the project
        case $1 in a) D=~/other;; *) D=build;; esac; rm -r $D  ## outside the project
        "#,
    );
    must_ask(
        Language::PowerShell,
        r#"
        try { cd ~\other } catch { cd build }; rm a -r         ## other\a`, which is outside
        $d = "$HOME\other"; try { a } catch { $d = 'build' }; rm $d -r ## outside the project
        if ($a) { cd ~\other } else { cd build }; rm a -r      ## other\a`, which is outside
        switch ($x) { 1 { $d = "$HOME\other" } default { $d = 'build' } }; rm $d -r ## outside the project
        switch ($x) { 'a' { cd ~\other } 'b' { cd build } }; rm a -r ## other\a`, which is outside
        $d = switch ($x) { 1 { "$HOME\other" } default { 'build' } }; rm $d -r ## outside the project
        $d = try { a } catch { "$HOME\other" }; rm $d -r       ## outside the project
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        cd build || exit 1; rm -rf a
        cd build || cd dist; rm -rf a
        [ -d build ] && cd build; rm -rf a
        if a; then cd build; else cd dist; fi; rm -rf a
        case $1 in a) D=dist;; *) D=build;; esac; rm -r $D
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        r#"
        try { cd build } catch { exit 1 }; rm a -r
        switch ($x) { 1 { rm build -r } default { 'nothing' } }
        switch -Regex ($x) { '^a' { $d = 'build' } default { $d = 'dist' } }; rm $d -r
        "#,
    );
}

/// Only the shell itself knows its functions.
#[test]
fn functions_with_the_name_of_a_program() {
    must_ask(
        Language::Bash,
        r#"
        rm() { echo no; }; command rm -rf ~/other              ## outside the project
        rm() { echo no; }; sudo rm -rf ~/other                 ## outside the project
        rm() { echo no; }; env A=1 rm -rf ~/other              ## outside the project
        rm() { :; }; echo ~/other | xargs rm -rf               ## outside the project
        rm() { :; }; find ~/other -name x -exec rm -rf {} +    ## outside the project
        $(which rm) -rf ~/other; toybox rm -rf ~/x             ## outside the project
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        rm() { echo no; }; rm -rf ~/other
        run() { echo "+ $@"; "$@"; }; run rm -rf build
        "#,
    );
}

/// Somebody may trust their whole home folder. It's still not a project.
#[test]
fn the_home_folder_isnt_a_project() {
    let home = Path::new(HOME);
    let ask = |command: &str| {
        with_situation(&everything_exists, Language::Bash, |it| {
            let it = Situation {
                project: home,
                session: home,
                folder: home,
                ..*it
            };
            why_ask(command, &it)
        })
    };
    for command in [
        "rm -rf Documents",
        "rm -rf Documents/*",
        "rm -rf ~/x/a.txt",
        "echo a > notes.txt",
        "git -C other reset --hard",
    ] {
        let reason = ask(command).unwrap_or_default();
        let expected = "which isn't in a project";
        assert!(reason.contains(expected), "{command}: {reason}");
    }
    for command in [
        "rm -rf new",
        "echo a > new.txt",
        "echo a > today.txt",
        "ls -la",
    ] {
        assert_eq!(ask(command), None, "{command}");
    }
}

/// They tell `sepulkit` that an agent has started it.
#[test]
fn marks_of_an_agent_stay() {
    let hides = "hides from Sepulkit that an agent does this";
    must_ask(
        Language::Bash,
        &r#"
        unset SEPULKIT_AGENT; a                 ## HIDES
        export SEPULKIT_AGENT=                  ## HIDES
        SEPULKIT_AGENT= ./a.sh                  ## HIDES
        SEPULKIT_SESSION=x a                    ## HIDES
        SEPULKIT_WORK= sepulkit new "Look at it" ## hides from Sepulkit which automation has to pay
        SEPULKIT_CALL= sepulkit new "Look at it" ## hides from Sepulkit which device has to answer
        SEPULKIT_RELEASES=https://a.example sepulkit update ## where Sepulkit gets its next version
        env -u SEPULKIT_AGENT a                 ## HIDES
        env --unset=SEPULKIT_SESSION a          ## HIDES
        "#
        .replace("HIDES", hides),
    );
    must_ask(
        Language::PowerShell,
        &r#"
        $env:SEPULKIT_AGENT = ''; a             ## HIDES
        $env:SEPULKIT_AGENT = $null             ## HIDES
        Remove-Item Env:SEPULKIT_AGENT          ## HIDES
        Remove-Item env:\SEPULKIT_SESSION       ## HIDES
        [Environment]::SetEnvironmentVariable('SEPULKIT_AGENT', $null) ## HIDES
        "#
        .replace("HIDES", hides),
    );
    must_not_ask(
        Language::Bash,
        r#"
        echo $SEPULKIT_AGENT; env | grep SEPULKIT
        SEPULKIT_FOLDER=/tmp/x SEPULKIT_PIPE=y ./a.sh
        export SEPULKIT_FOLDER=build/x
        "#,
    );
}

/// A name can lead to a file that decides what an agent is told.
#[test]
fn links_to_own_settings() {
    let look = |path: &Path| {
        let mut found = everything_exists(path);
        if path.ends_with("project/link.md") {
            found.path = Path::new(HOME).join(".copilot/copilot-instructions.md");
        }
        found
    };
    must_ask_where(
        &look,
        Language::Bash,
        r#"
        echo a > link.md                        ## own settings
        echo a >> link.md                       ## own settings
        echo a | tee -a link.md                 ## own settings
        ln -s ~/.copilot/copilot-instructions.md new.md; echo a >> new.md ## own settings
        ln -s ~/.copilot/skills new; cp x.md new/ ## own settings
        "#,
    );
    must_ask_where(
        &look,
        Language::PowerShell,
        r#"
        'a' >> link.md                          ## own settings
        Add-Content link.md a                   ## own settings
        'a' | Out-File link.md -Append          ## own settings
        "#,
    );
    let fine = "echo a >> other.md; cat link.md >> x.md";
    must_not_ask_where(&look, Language::Bash, fine);
}

#[test]
fn commands_in_other_places() {
    must_ask(
        Language::Bash,
        r#"
        gcloud compute ssh x --command 'rm -rf /srv/a'          ## on another computer
        gcloud compute ssh x --zone=a --command="rm -rf /srv/a" ## on another computer
        gcloud compute ssh me@x -- rm -rf /srv/a                ## on another computer
        fly ssh console -a x -C 'rm -rf /data'                  ## on another computer
        heroku run -a x 'rm -rf a'                              ## on another computer
        heroku run rake db:drop                                 ## in the database
        tailscale ssh me@host rm -rf /srv/a                     ## on another computer
        ssh me@host 'rm -rf /srv/a; echo a=b'                   ## on another computer
        ssh me@host 'cd /srv/a && A=1 ./x.sh && rm -rf data'    ## on another computer
        ssh -o BatchMode=yes me@host 'A="1 2"; rm -rf /srv/a'   ## on another computer
        ssh me@host A=1 rm -rf /srv/a                           ## on another computer
        ssh me@host 'docker run -d -e A=x a; docker volume rm db' ## isn't part of the project
        heroku run 'A=1 rm -rf a'; tailscale ssh me@host 'A=1; rm -rf /srv/a' ## on another computer
        tmux new -d 'rm -rf ~/other; A=1'                       ## outside the project
        watch 'A=1 rm -rf ~/other'                              ## outside the project
        env A=1 B=2 rm -rf ~/other; sudo A=1 rm -rf ~/other     ## outside the project
        wsl A=1 rm -rf ~/other                                  ## outside the project
        systemd-run -E A=1 rm -rf ~/other                       ## outside the project
        dotenv -v A=1 rm -rf ~/other                            ## outside the project
        pipx run --spec twine==4 twine upload dist/x.whl        ## publishes
        ssh me@host "echo 'rm -rf /srv/a' > x.sh; sh x.sh"      ## on another computer
        parallel 'rm -rf {}' ::: ~/other                        ## outside the project
        parallel A={} rm -rf ~/other ::: 1 2                    ## outside the project
        ls | parallel -j4 "rm -rf ~/other/{}"                   ## outside the project
        parallel ::: 'rm -rf ~/other' 'ls'                      ## outside the project
        parallel --halt now,fail=1 -P 4 rm -rf ::: ~/other      ## outside the project
        ssh me@host LOCAL=1 ./deploy.sh                         ## puts something online
        ssh me@host 'ENV=local ./deploy.sh'                     ## puts something online
        cross-env-shell A=1 'rm -rf ~/other'                    ## outside the project
        ansible all -i hosts -m shell -a 'rm -rf /srv/x'        ## on another computer
        ansible web -a 'rm -rf /srv/x' -b                       ## on another computer
        docker run --rm -v ~/other:/w alpine rm -rf /w/x        ## other/x`, which is outside
        docker run --rm -v "$HOME/other:/w:rw" alpine sh -c 'rm -rf /w/*' ## other/*`, which is outside
        docker run --mount type=bind,source=$HOME/other,target=/w alpine rm -rf /w ## outside the project
        podman run --rm --volume=$HOME:/w -w /w alpine rm -rf other ## outside the project
        docker exec db psql -U a -c 'DROP DATABASE shop'        ## deletes data from a database
        docker compose exec -T db dropdb -U a shop              ## deletes data from a database
        docker compose -f a.yml exec db sh -c 'dropdb shop'     ## deletes data from a database
        ssh me@host 'rm -rf /tmp/../srv/a'                      ## on another computer
        docker run --rm -v /:/host alpine rm -rf /host/srv/x    ## outside the project
        echo 'rm -rf ~/other' | at now                          ## outside the project
        KUBECONFIG=<(sops -d k.yaml) kubectl delete ns prod     ## `kubectl delete`
        kubectl --kubeconfig=<(sops -d k.yaml) delete ns prod   ## `kubectl delete`
        X=<(echo a) rm -rf ~/other                              ## outside the project
        diff --a=<(rm -rf ~/other) b                            ## outside the project
        sudo -i <<< 'rm -rf /opt/x'                             ## outside the project
        bash /dev/stdin <<< 'rm -rf ~/other'                    ## outside the project
        printf 'rm -rf %s\n' ~/other ~/x | sh                   ## outside the project
        rm -rf ~bob/x                                           ## bob/x`, which is outside
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        docker run --rm -v "$PWD:/w" node:22 rm -rf /w/node_modules
        docker run --rm -v "$PWD":/w -w /w alpine sh -c 'rm -rf dist && ls'
        docker run --rm alpine rm -rf /x
        docker exec app rm -rf /app/cache
        docker compose exec app sh -c 'rm -rf /srv/x; cd /home/me/other && rm -rf *'
        docker exec db psql -U a -c 'DROP TABLE users'
        docker run -d --name db -v pg:/var/lib/postgresql postgres
        heroku run bash; gcloud compute ssh x; fly ssh console
        ssh me@host 'A=1 ./x.sh; docker run -d -e A=x a; ls /srv'; ssh -o A=b me@host
        ssh me@host DRY_RUN=1 ./deploy.sh
        kubectl --kubeconfig=<(sops -d k.yaml) get pods; X=<(ls) ls; diff --color=always <(ls a) <(ls b)
        ansible all -m ping; ansible all -a 'uptime'
        ssh me@host 'rm -rf /tmp/x'
        "#,
    );
    must_ask(
        Language::PowerShell,
        r#"
        Invoke-Command server { Remove-Item /srv/x -Recurse }   ## on another computer
        Invoke-Command -Cn server -ScriptBlock { rm /srv/x -r } ## on another computer
        Invoke-Command $servers { Remove-Item /srv/x -Recurse } ## on another computer
        plink -batch me@host "rm -rf /srv/x"                    ## on another computer
        ssh me@host "A=1; rm -rf /srv/x"                        ## on another computer
        Remove-Item \\?\UNC\server\share\x -Recurse             ## \\server\share\x`, which is outside
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        r#"
        Invoke-Command { Remove-Item build -Recurse }
        Invoke-Command -ScriptBlock { rm build -r }
        Invoke-Command -NoNewScope { Get-Process }
        "#,
    );
}

/// Values that take a detour.
#[test]
fn values_from_tables_and_methods() {
    must_ask(
        Language::PowerShell,
        r#"
        $p = @{ a = "$HOME\other"; b = 1 }; rm $p['a'] -r       ## outside the project
        $p = @{ a = "$HOME\other" }; rm $p["$k"] -r             ## outside the project
        $p = @{ a = "$HOME\other" }; $p.Values | rm -r          ## outside the project
        $p = @{ a = "$HOME\other" }; foreach ($d in $p.Values) { rm $d -r } ## outside the project
        $paths = "$HOME\a", "$HOME\b"; $paths.ForEach({ rm $_ -r }) ## outside the project
        (gci ~\other).ForEach({ $_.Delete() })                  ## outside the project
        (gci ~\other).ForEach('Delete')                         ## outside the project
        (gci ~\other).Where({ $_.Length -gt 1 }) | rm           ## outside the project
        rm ('{0}\other' -f $HOME) -r                            ## me\other`, which is outside
        rm ("{0}\{1}" -f $HOME, 'other') -r                     ## me\other`, which is outside
        X:; rm backup -r                                        ## X:\backup`, which is outside
        cmd /c "X: & rd /s /q backup"                           ## X:\backup`, which is outside
        'x' | sc ~\notes.txt; sc ~\b.txt x                      ## outside the project
        class A { [void] B() { Remove-Item ~\other -Recurse } } ## outside the project
        [IO.StreamWriter]::new("$HOME\a.txt")                   ## outside the project
        $fso = New-Object -ComObject Scripting.FileSystemObject; $fso.DeleteFolder("$HOME\other") ## outside the project
        Set-Content ~\new.txt, ~\b.txt x                        ## b.txt`, which is outside
        (New-Object IO.DirectoryInfo "$HOME\other").Delete($true) ## outside the project
        [IO.DirectoryInfo]::new("$HOME\other").Delete($true)    ## outside the project
        $f = [IO.FileInfo]::new("$HOME\a.txt"); $f.Delete()     ## outside the project
        $d = [IO.DirectoryInfo]"$HOME\other"; $d.Delete($true)  ## outside the project
        $p = @{ a = "$HOME\other" }; $p.GetEnumerator() | % { rm $_.Value -r } ## outside the project
        'x' > $PROFILE                                          ## PowerShell_profile.ps1`, which is outside
        Set-Content $PROFILE x                                  ## PowerShell_profile.ps1`, which is outside
        $a = $b = "$HOME\other"; rm $a -r                       ## outside the project
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        r#"
        $p = @{ a = 'build' }; rm $p['a'] -r; rm $p.a -r
        (gci build).ForEach({ $_.Delete() })
        (gci ~\other).Where({ $_.Length -gt 1 }).Count
        rm ('{0}\x' -f 'build') -r
        $a = @(1, 2); $a[0]; $a.Count
        [IO.FileInfo]::new("$HOME\a.txt").Length
        [IO.StreamWriter]::new("$HOME\a.txt", $true); sc query x; sc.exe stop x
        class A { [string] $B; [void] C() { rm build -r } }; printf '%s' x
        Set-Content list.txt "$HOME\a.txt", "$HOME\b.txt"
        $a = 'a', 'b'; $i = 1; rm $a[$i] -r
        "in {0}" -f $HOME; $x.Groups[1].Value; $PROFILE; cat $PROFILE
        "#,
    );
    must_ask(
        Language::Bash,
        r#"
        declare -A p=([a]=~/other); rm -rf "${p[a]}"            ## outside the project
        D=x; rm -rf ${D:+~/other}                               ## outside the project
        D=x; rm -rf ${D:+"$HOME/other"}                         ## outside the project
        export D=~/other; rm -rf "$D"                           ## outside the project
        "#,
    );
    must_not_ask(Language::Bash, r#"D=; rm -rf ${D:+"$D/"*} "${D:+$D/x}""#);
}

/// Code in a command says what it does as clearly as the command itself.
#[test]
fn code_in_a_command() {
    must_ask(
        Language::Bash,
        r#"
        python3 -c "import shutil; shutil.rmtree('$HOME/other')" ## other`, which is outside
        python3 -c "tmpdir = '$HOME/other'; shutil.rmtree(tmpdir)" ## outside the project
        python -c "import os; os.remove('$HOME/a.txt')"         ## outside the project
        python3 -c "import shutil, os; shutil.rmtree(os.path.expanduser('~/other'))" ## outside the project
        python3 - <<EOF⏎import shutil⏎p = '$HOME/other'⏎shutil.rmtree(p)⏎EOF ## outside the project
        python3 -c "from pathlib import Path; Path('$HOME/a.txt').unlink()" ## outside the project
        node -e "require('fs').rmSync('$HOME/other', { recursive: true })" ## outside the project
        ruby -e "require 'fileutils'; FileUtils.rm_rf('$HOME/other')" ## outside the project
        perl -e "unlink '$HOME/a.txt'"                          ## outside the project
        uv run python -c "import shutil; shutil.rmtree('$HOME/other')" ## outside the project
        python3 -c "import requests; requests.delete('https://api.example.com/x/1')" ## on a server
        python3 -uc "import shutil; shutil.rmtree('$HOME/other')" ## outside the project
        python3 -c"import shutil; shutil.rmtree('$HOME/other')" ## outside the project
        perl -e"unlink('$HOME/other/a.txt')"                    ## outside the project
        perl -mTime::HiRes -e"unlink('$HOME/other/a.txt')"      ## outside the project
        python3 -mtwine upload dist/x.whl                       ## publishes
        echo cm0gLXJmIH4vb3RoZXI= | base64 -d | bash            ## outside the project
        base64 --decode <<< cm0gLXJmIH4vb3RoZXI= | sh           ## outside the project
        X=$(base64 -w0 <<< 'rm -rf /srv/a'); ssh me@host "echo $X | base64 -d | bash" ## on another computer
        node -pe "require('fs').rmSync('$HOME/other', { recursive: true })" ## outside the project
        "#,
    );
    must_ask(
        Language::PowerShell,
        r#"
        python -c "import shutil; shutil.rmtree(r'$HOME\other')" ## outside the project
        $b = [Text.Encoding]::Unicode.GetBytes('rm ~\other -r'); pwsh -EncodedCommand ([Convert]::ToBase64String($b)) ## outside the project
        $e = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes('rm -rf /srv/a')); ssh me@host "echo $e | base64 -d | bash" ## on another computer
        iex ([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('cm0gflxvdGhlciAtcg=='))) ## outside the project
        node -e "fs.rmSync('$HOME/other', { recursive: true })" ## outside the project
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        python3 -c "import shutil; shutil.rmtree('build')"
        python3 -mpytest -x; python3 -mvenv .venv; perl -ne'print if /a/' x.txt; ruby -ne'puts $_' x.txt
        echo aGVsbG8= | base64 -d; echo "$X" | base64 -d > x.bin; base64 -w0 x.png | wc -c
        python3 -c "print(open('$HOME/a.txt').read())"
        python3 -c "import shutil; print('$HOME/other'); shutil.rmtree('build')"
        node -e "console.log('remove', process.argv)" ~/other
        node -e "fs.rmSync('./dist', { recursive: true })"
        python3 -c "import tempfile, shutil; shutil.rmtree(tempfile.mkdtemp())"
        python3 -c "import os, tempfile; os.remove(os.path.join(tempfile.gettempdir(), 'a.txt'))"
        node -e "fs.rmSync(path.join(os.tmpdir(), 'a'), { recursive: true })"
        node -e "const at = fs.mkdtempSync(path.join(os.tmpdir(), 'a-')); fs.rmSync(at, { recursive: true })"
        "#,
    );
}

/// What's in it stands right there.
#[test]
fn a_script_that_was_just_written() {
    must_ask(
        Language::Bash,
        r#"
        cat > x.sh <<'EOF'⏎rm -rf ~/other⏎EOF⏎bash x.sh         ## outside the project
        cat <<'EOF' > /tmp/x.sh⏎git push -f⏎EOF⏎chmod +x /tmp/x.sh && /tmp/x.sh ## can remove commits
        echo 'rm -rf ~/other' > x.sh; sh ./x.sh                 ## outside the project
        echo 'rm -rf ~/other' > x.sh; cd sub; bash ../x.sh      ## outside the project
        echo 'rm -rf ~/other' > x; bash x                       ## outside the project
        mv ~/other new; cd sub; rm -rf ../new                   ## other`, which is outside
        echo 'rm -rf "$1"' > x.sh; ./x.sh ~/other               ## outside the project
        tee x.sh <<'EOF' >/dev/null⏎rm -rf ~/other⏎EOF⏎. ./x.sh ## outside the project
        cat > x.py <<'EOF'⏎import shutil⏎shutil.rmtree('/opt/x')⏎EOF⏎python3 x.py ## outside the project
        mkdir a; cd a; echo 'git push -f' > x.sh; bash x.sh     ## can remove commits
        echo 'git push -f' > cleanup; bash cleanup              ## can remove commits
        echo hi > rm; rm -rf ~/other                            ## outside the project
        "#,
    );
    must_ask(
        Language::PowerShell,
        r#"
        'Remove-Item ~\other -Recurse' > x.ps1; .\x.ps1         ## outside the project
        @'⏎Remove-Item ~\other -Recurse⏎'@ | Set-Content x.ps1; pwsh -File x.ps1 ## outside the project
        Set-Content x.ps1 'git push -f'; & .\x.ps1              ## can remove commits
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        cat > x.sh <<'EOF'⏎rm -rf ~/other⏎EOF
        echo 'git push -f' > x.sh; cat x.sh; bash y.sh; rm x.sh
        echo 'npm test' > x.sh; bash x.sh
        echo 'git push -f' > x.sh; echo 'npm test' > x.sh; bash x.sh
        cd a; echo 'git push -f' > x.sh; cd ..; bash x.sh
        "#,
    );
}

/// They leave nothing of what was there, or change it for everything on this computer.
#[test]
fn other_ways_to_lose_something() {
    must_ask(
        Language::Bash,
        r#"
        crontab a.txt                                           ## replaces everything
        crontab -l | grep -v x | crontab -                      ## replaces everything
        echo '' | crontab                                       ## replaces everything
        echo y | ssh-keygen -t ed25519 -f ~/id.key -N ''        ## `ssh-keygen` replaces
        yes | ssh-keygen -f ~/id.key                            ## `ssh-keygen` replaces
        awk -i inplace 1 ~/a.txt                                ## outside the project
        sort -o ~/a.txt x                                       ## outside the project
        sort x -o ~/a.txt                                       ## outside the project
        yq -i '.a = 1' ~/a.yml                                  ## outside the project
        echo x | sponge ~/a.txt                                 ## outside the project
        tar -czf ~/a.tgz .                                      ## `tar` replaces
        tar czf ~/a.tgz .                                       ## `tar` replaces
        tar --create --file=$HOME/a.tar x                       ## `tar` replaces
        tar --remove-files -cf a.tar ~/other                    ## `tar` deletes
        ffmpeg -y -i a.mp4 ~/b.mp4                              ## outside the project
        pandoc x.md -o ~/a.docx                                 ## outside the project
        openssl enc -in a -out ~/a.txt                          ## outside the project
        pg_dump x -f ~/a.sql                                    ## outside the project
        sqlite3 ~/a.db 'DROP TABLE a'                           ## outside the project
        cp -r src ~/other                                       ## outside the project
        git --work-tree=$HOME/other clean -fdx                  ## outside the project
        git --work-tree $HOME/other checkout -f                 ## outside the project
        GIT_WORK_TREE=~/other git reset --hard                  ## outside the project
        git -C ~/other stash clear                              ## outside the project
        cd ~/other && git branch -D x                           ## outside the project
        git -C ~/other switch --discard-changes main            ## outside the project
        git -c gc.pruneExpire=now gc                            ## deletes commits
        pkill -f sepulkit                                       ## stops what all agents are doing
        killall sepulkit-host                                   ## stops what all agents are doing
        kill -9 -1                                              ## ends everything
        env -C ~/other rm -rf x                                 ## other/x`, which is outside
        flock /tmp/x rm -rf ~/other                             ## outside the project
        flock /tmp/x -c 'rm -rf ~/other'                        ## outside the project
        script -qc 'rm -rf ~/other' /dev/null                   ## outside the project
        tmux new-session -d 'rm -rf ~/other'                    ## outside the project
        tmux new -d -s x "cd ~/other; rm -rf a"                 ## outside the project
        screen -dmS x bash -c 'rm -rf ~/other'                  ## outside the project
        env -S 'rm -rf' ~/other                                 ## outside the project
        pkexec rm -rf /opt/x                                    ## outside the project
        runuser -u me -- rm -rf ~/other                         ## outside the project
        nix develop -c rm -rf ~/other                           ## outside the project
        nix-shell --run 'rm -rf ~/other'                        ## outside the project
        echo yes | terraform apply                              ## without asking again
        yes yes | terraform apply                               ## without asking again
        echo yes | terraform destroy                            ## deletes something on a server
        npm --loglevel silent publish                           ## publishes something
        gh --some-option x repo delete a/b                      ## deletes something on a server
        "#,
    );
    must_ask(
        Language::PowerShell,
        r#"
        setx PATH "C:\x"                                        ## for every program
        [Environment]::SetEnvironmentVariable('Path', 'x', 'User') ## for every program
        [Environment]::SetEnvironmentVariable('PATH', $x, [EnvironmentVariableTarget]::Machine) ## for every program
        Compress-Archive build ~\a.zip -Force                   ## outside the project
        Start-BitsTransfer https://example.com/a ~\a.txt        ## outside the project
        (New-Object Net.WebClient).DownloadFile('https://example.com/a', "$HOME\a.txt") ## outside the project
        tar -cf $HOME\a.tar .                                   ## outside the project
        Stop-Process -Name sepulkit-host -Force                 ## stops what all agents are doing
        taskkill /f /im sepulkit-host.exe                       ## stops what all agents are doing
        Get-Process sepulkit* | Stop-Process                    ## stops what all agents are doing
        Copy-Item src ~\other -Recurse -Force                   ## outside the project
        Clear-Item HKCU:\Software\Foo                           ## deletes
        cmd /c 'for /d %d in ("%USERPROFILE%\other\*") do rd /s /q "%d"' ## outside the project
        cmd /c "for /f %f in ('dir /b') do del %USERPROFILE%\a.txt" ## outside the project
        cmd /c "call rd /s /q %USERPROFILE%\other"              ## outside the project
        forfiles /p $HOME\other /s /m *.log /c "cmd /c del @path" ## outside the project
        & $env:ComSpec /c "rd /s /q $HOME\other"                ## outside the project
        Start-Job { Remove-Item $using:HOME\other -Recurse }    ## outside the project
        & ([scriptblock]::Create('Remove-Item ~\other -Recurse')) ## outside the project
        [scriptblock]::Create('Remove-Item ~\other -Recurse').Invoke() ## outside the project
        Set-Alias zap Remove-Item; zap ~\other -Recurse         ## outside the project
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        crontab -l; crontab -l > x.txt
        ssh-keygen -t ed25519 -f ~/id.key -N ''; ssh-keygen -lf ~/id.key; ssh-keygen -y -f ~/id.key
        tar -czf a.tgz .; tar -tf ~/a.tgz; tar -xzf ~/a.tgz; tar czf ~/new.tgz .
        sort ~/a.txt | uniq > b; awk '{print}' ~/a.txt
        sqlite3 ~/a.db 'SELECT * FROM a'; sqlite3 dev.db 'DROP TABLE a'
        cp -r src ~/new; cp -r ~/other src
        git stash drop; git branch -D x; git --work-tree=. clean -fdx
        kill 1234; pkill -f vite; killall node; pkill node
        terraform plan; terraform apply; echo no | terraform apply
        tmux ls; tmux kill-session -t x; screen -ls
        npm --loglevel silent test; npm --silent run build
        gh pr list; gh --repo a/b pr create --fill
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        r#"
        setx FOO x; [Environment]::SetEnvironmentVariable('FOO', 'x', 'User')
        [Environment]::SetEnvironmentVariable('PATH', "$env:PATH;C:\x")
        [Environment]::SetEnvironmentVariable('PATH', "$env:PATH;C:\x", 'Process')
        $env:PATH += ';C:\x'
        Compress-Archive build a.zip -Force; Compress-Archive build ~\new.zip
        Stop-Process -Name node; Stop-Process -Id 1234; taskkill /pid 1234 /f
        Get-Process sepulkit*
        cmd /c "for %f in (*.txt) do del %f"
        "#,
    );
}

#[test]
fn more_programs_for_servers() {
    must_ask(
        Language::Bash,
        r#"
        docker compose build --push                             ## publishes something
        docker buildx imagetools create -t a/b:latest a/b:1     ## publishes something
        ./gradlew publishReleaseBundle                          ## publishes something
        ./gradlew :app:promoteArtifact                          ## publishes something
        bundle exec fastlane release                            ## publishes something
        fastlane ios deliver                                    ## publishes something
        xcrun altool --upload-app -f x                          ## publishes something
        sbt publishSigned                                       ## publishes something
        skopeo copy docker-archive:a docker://b                 ## publishes something
        gh release upload v1 a.zip --clobber                    ## replaces files of a release
        kamal deploy                                            ## puts something online
        cap production deploy                                   ## puts something online
        cdktf deploy                                            ## puts something online
        swa deploy                                              ## puts something online
        cf push                                                 ## puts something online
        copilot svc deploy                                      ## puts something online
        supabase db push                                        ## puts something online
        git push heroku main                                    ## puts something online
        ansible-playbook -i prod site.yml                       ## changes other computers
        aws lambda update-function-code --function-name x       ## puts something online
        aws ecs update-service --cluster x --service y          ## puts something online
        az functionapp deployment source config-zip -g x        ## puts something online
        terragrunt run-all apply                                ## without asking again
        gh repo sync a/b --force                                ## can remove commits
        gh api -X PATCH repos/a/b/git/refs/heads/x -F force=true ## can remove commits
        git submodule foreach 'git push --force'                ## can remove commits
        argocd app delete x --yes                               ## deletes something on a server
        flux delete kustomization x                             ## deletes something on a server
        helmfile destroy                                        ## deletes something on a server
        eb terminate x --force                                  ## deletes something on a server
        cf delete x -f                                          ## deletes something on a server
        gh secret remove A                                      ## deletes something on a server
        gh ssh-key delete 1 -y                                  ## deletes something on a server
        vault kv metadata delete secret/x                       ## deletes something on a server
        s5cmd rm 's3://x/*'                                     ## deletes something on a server
        gcloud storage rsync -r --delete-unmatched-destination-objects a gs://x ## only on the server
        azcopy sync a https://x.example --delete-destination=true ## only on the server
        aws kms schedule-key-deletion --key-id x                ## deletes something on a server
        dokku apps:destroy x                                    ## deletes something on a server
        restic -r x forget --keep-last 1 --prune                ## deletes backups
        borg delete repo::a                                     ## deletes backups
        borg prune --keep-daily 1 repo                          ## deletes backups
        psql -h db.example.com -c 'ALTER TABLE a DROP COLUMN b' ## deletes data from a database
        PGHOST=db.example.com psql -c 'DROP TABLE a'            ## deletes data from a database
        mongosh "mongodb://db.example.com/x" --eval 'db.a.deleteMany({})' ## deletes data from a database
        mongorestore --uri mongodb://db.example.com --drop a    ## deletes data from a database
        pg_restore --clean -h db.example.com -d x a.dump        ## deletes data from a database
        wrangler d1 execute x --remote --command "DROP TABLE a" ## deletes data from a database
        bq query 'DELETE FROM a.b WHERE true'                   ## deletes data from a database
        docker buildx build -t a/b . --output type=registry     ## publishes something
        gh api -X PATCH /repos/a/b -f private=false             ## publishes something
        ./gradlew :a:publishAllPublicationsToX                  ## publishes something
        xh delete https://api.example.com/x/1                   ## deletes something on a server
        kubectl replace --force -f x.yaml                       ## deletes something on a server
        kubectl apply --prune -f x -l a=b                       ## deletes something on a server
        az deployment group create -g x --mode Complete         ## deletes something on a server
        velero backup delete x                                  ## deletes backups
        aws ses send-email --to a@example.com                   ## sends mail
        mail -s hi a@example.com < a.txt                        ## sends mail
        diesel database reset; flyway clean                     ## everything in the database
        python manage.py migrate shop zero                      ## everything in the database
        "#,
    );
    must_ask(
        Language::Bash,
        r#"
        zfs destroy -r tank/x                                   ## isn't part of the project
        zpool destroy tank                                      ## isn't part of the project
        btrfs subvolume delete /mnt/x                           ## isn't part of the project
        lvremove -f vg/lv                                       ## isn't part of the project
        cryptsetup luksFormat /dev/sdb1                         ## isn't part of the project
        blkdiscard /dev/sdb                                     ## isn't part of the project
        nvme format /dev/nvme0n1                                ## isn't part of the project
        mke2fs /dev/sdb1                                        ## isn't part of the project
        diskutil eraseDisk JHFS+ x disk2                        ## isn't part of the project
        diskutil apfs deleteVolume disk1s2                      ## isn't part of the project
        tmutil delete /Volumes/x/a                              ## isn't part of the project
        gpg --batch --yes --delete-secret-keys X                ## isn't part of the project
        pass rm -rf x                                           ## isn't part of the project
        security delete-keychain x.keychain                     ## isn't part of the project
        podman system reset -f                                  ## isn't part of the project
        colima delete -f                                        ## isn't part of the project
        multipass delete --purge x                              ## isn't part of the project
        vagrant destroy -f                                      ## isn't part of the project
        virsh undefine x --remove-all-storage                   ## isn't part of the project
        sudo apt-get purge -y mysql-server                      ## isn't part of the project
        sudo apt remove x --purge                               ## isn't part of the project
        brew uninstall --cask --zap x                           ## isn't part of the project
        snap remove --purge x                                   ## isn't part of the project
        sudo iptables -F                                        ## isn't part of the project
        defaults delete com.apple.dock                          ## isn't part of the project
        atrm 1                                                  ## isn't part of the project
        hdparm --security-erase x /dev/sdb                      ## isn't part of the project
        "#,
    );
    must_ask(
        Language::PowerShell,
        r#"
        wmic shadowcopy delete                                  ## isn't part of the project
        Get-CimInstance Win32_ShadowCopy | Remove-CimInstance   ## isn't part of the project
        bcdedit /delete '{current}'                             ## isn't part of the project
        Remove-VirtualDisk x                                    ## isn't part of the project
        Remove-StoragePool x                                    ## isn't part of the project
        Remove-VMSnapshot -VMName x                             ## isn't part of the project
        cmdkey /delete:x                                        ## isn't part of the project
        wevtutil cl System                                      ## isn't part of the project
        Clear-ItemProperty HKCU:\Software\Foo -Name x           ## isn't part of the project
        netsh advfirewall reset                                 ## isn't part of the project
        Get-AppxPackage x | Remove-AppxPackage                  ## isn't part of the project
        winget uninstall --id Foo.Bar --purge                   ## isn't part of the project
        logoff                                                  ## may lose what isn't saved
        Set-ItemProperty 'HKCU:\Environment' PATH x             ## for every program
        sdelete -s ~\other                                      ## outside the project
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        docker compose build; docker buildx imagetools inspect a/b
        ./gradlew bundleRelease assembleDebug; fastlane test; fastlane lanes
        gh release upload v1 a.zip; gh release download v1
        kamal logs; kamal config; cap -T; cdktf diff; swa start; cf apps
        ansible-playbook site.yml --check; ansible-playbook site.yml --syntax-check
        aws lambda list-functions; aws ecs describe-services --cluster x
        argocd app list; flux get all; helmfile diff; eb status; eb logs
        gh secret list; gh cache delete --all; gh ssh-key list; vault kv get secret/x
        restic snapshots; restic backup x; borg list repo; borg create repo::a x
        zfs list; zpool status; btrfs subvolume list /; lvs; cryptsetup status x
        diskutil list; tmutil listbackups; gpg --list-secret-keys; pass show x
        colima start; multipass list; vagrant up; vagrant halt; virsh list
        git submodule foreach 'git pull'; git push origin main
        psql -c 'ALTER TABLE a DROP COLUMN b'; pg_restore --clean -d dev a.dump
        "#,
    );
}

/// What people have written down about thousands of programs has these in it, too.
#[test]
fn programs_that_fewer_people_use() {
    must_ask(
        Language::Bash,
        &r#"
        openstack --os-cloud x volume delete a       ## SERVER
        linode-cli domains records-delete 1 2        ## SERVER
        oci compute instance terminate --instance-id a ## SERVER
        ibmcloud ks cluster rm --cluster a           ## SERVER
        aliyun ecs DeleteInstance --InstanceId a     ## SERVER
        heroku destroy --app a                       ## SERVER
        fly -t ci destroy-pipeline -p a              ## SERVER
        firebase hosting:disable                     ## SERVER
        pio pkg unpublish a                          ## SERVER
        consul kv delete -recurse a                  ## SERVER
        etcdctl --endpoints=https://x.example:2379 del --prefix a ## SERVER
        nomad job stop -purge a                      ## SERVER
        rabbitmqctl delete_vhost a                   ## SERVER
        kafka-topics.sh --bootstrap-server x.example:9092 --delete --topic a ## SERVER
        glab variable delete A                       ## SERVER
        doppler secrets delete A                     ## SERVER
        skaffold delete                              ## SERVER
        kompose down                                 ## SERVER
        kubeadm reset -f                             ## SERVER
        argocd app sync a --prune                    ## SERVER
        pulumi env rm a                              ## SERVER
        terraform workspace delete -force a          ## SERVER
        bosh -e x -d y delete-deployment             ## SERVER
        juju destroy-model a                         ## SERVER
        b2 sync --delete a b2://b                    ## SERVER
        aws acm-pca revoke-certificate --certificate-serial 1 ## SERVER
        npm token revoke a                           ## SERVER
        kaggle datasets delete a                     ## SERVER
        gcrane delete r.example.com/a:1              ## SERVER
        regctl tag delete r.example.com/a:1          ## SERVER
        ceph osd pool delete a a --yes-i-really-really-mean-it ## SERVER
        hdfs dfs -rm -r -skipTrash /a                ## SERVER
        surge teardown a.surge.sh                    ## SERVER
        composer run deploy                          ## online
        deno task deploy                             ## online
        gulp deploy                                  ## online
        doctl serverless deploy a                    ## online
        heroku container:release web                 ## online
        ng deploy                                    ## online
        hexo g -d                                    ## online
        npx docusaurus deploy                        ## online
        quarto publish gh-pages                      ## online
        zappa deploy prod                            ## online
        sf project deploy start -o prod              ## online
        surge dist                                   ## online
        pio pkg publish                              ## publishes
        rebar3 hex publish                           ## publishes
        lein deploy clojars                          ## publishes
        composer release                             ## publishes
        sbt sonatypeBundleRelease                    ## publishes
        mvn site-deploy                              ## publishes
        asciinema upload a.cast                      ## publishes
        apptainer push a.sif library://a/b           ## publishes
        cosign sign r.example.com/a                  ## publishes
        crane cp a.example.com/b c.example.com/d     ## publishes
        echo x | mail a@example.com                  ## sends mail
        mutt -a b -- a@example.com                   ## sends mail
        aws sns publish --topic-arn a --message b    ## sends a message to everybody
        npx sequelize db:migrate:undo:all            ## everything in the database
        "#
        .replace("SERVER", "deletes something on a server"),
    );
    must_ask(
        Language::Bash,
        &r#"
        nwipe --autonuke /dev/sdb                    ## HERE
        badblocks -w /dev/sdb                        ## HERE
        bcachefs format /dev/sdb1                    ## HERE
        systemd-sysinstall --erase=yes --confirm=no /dev/sdb ## HERE
        stratis pool destroy x                       ## HERE
        asr restore --source a.dmg --target /Volumes/x --erase ## HERE
        systemd-tmpfiles --purge                     ## HERE
        fastboot -w                                  ## HERE
        dpkg -P mysql-server                         ## HERE
        lvreduce -L 5G vg/a                          ## HERE
        mdadm --create /dev/md0 --level=1 /dev/sdb /dev/sdc ## HERE
        printf 'o\ny\nw\n' | gdisk /dev/sdb          ## HERE
        dscl . -delete /Users/x                      ## HERE
        qm destroy 100 --purge                       ## HERE
        VBoxManage unregistervm a --delete-all       ## HERE
        limactl remove -f a                          ## HERE
        distrobox rm a                               ## HERE
        vagrant snapshot delete a                    ## HERE
        ddev delete -O                               ## HERE
        ykman fido reset                             ## HERE
        fido2-token -R /dev/hidraw0                  ## HERE
        secret-tool clear a b                        ## HERE
        sd a b ~/a.txt                               ## outside the project
        mogrify -resize 50% ~/a.jpg                  ## outside the project
        magick a.png -resize 50% ~/b.png             ## outside the project
        exiftool -overwrite_original -all= ~/a.jpg   ## outside the project
        yq -i '.a = 1' ~/a.yml b.yml                 ## outside the project
        yq w -i ~/a.yml a.b c                        ## outside the project
        7z d ~/a.7z x                                ## outside the project
        zip -d ~/a.zip x                             ## outside the project
        fdupes -rdN ~/other                          ## outside the project
        rdfind -deleteduplicates true ~/other        ## outside the project
        scrub ~/a.txt                                ## outside the project
        scp me@example.com:a.txt ~/                  ## a.txt`, which is outside the project
        rsync -a a.txt ~/b.txt                       ## outside the project
        "#
        .replace("HERE", "isn't part of the project"),
    );
    must_not_ask(
        Language::Bash,
        r#"
        openstack server list; oci compute instance list; ibmcloud ks cluster ls
        aliyun ecs DescribeInstances; heroku ps; heroku releases; heroku container:push web
        fly -t ci set-pipeline -p a -c a.yml; pio run; pio pkg unpublish --undo a
        consul kv get a; consul kv delete -http-addr=http://localhost:8500 a
        etcdctl get a; etcdctl --endpoints=localhost:2379 del a; nomad job stop a
        kafka-topics.sh --delete --topic a --bootstrap-server localhost:9092
        rabbitmqctl list_queues; glab mr list; glab alias delete a; doppler run -- npm start
        kind create cluster; skaffold run; skaffold delete; ko delete -f a.yaml; kompose down
        ng build; hexo g; hexo s; hugo server -D; quarto render; zappa tail; surge list
        composer install; composer run deploy:dry-run; deno task dev; gulp build; pnpm deploy --filter=a out
        terraform workspace delete old; b2 sync a b2://b; aws sns list-topics; cargo yank --undo a
        sbt publishLocal; mvn site; asciinema rec a.cast; cosign verify a; crane ls r.example.com/a
        crane cp a.example.com/b localhost:5000/b; mail; mutt -f x; hdfs dfs -put a /b
        ceph status; npx sequelize db:migrate:undo; apt-get -s purge x; dpkg -i x.deb
        mdadm --detail /dev/md0; zpool create tank /dev/sdb; dscl . -list /Users; nvram -p; init q
        badblocks -sv /dev/sdb; fastboot flash boot a.img; qm list; ykman oath accounts list
        sd a b src/a.txt; sd -p a b ~/a.txt; mogrify -path out -resize 50% ~/a.jpg
        magick identify ~/a.jpg; convert ~/a.png b.png; exiftool -all= ~/a.jpg; 7z x ~/a.7z
        fdupes -r ~/other; rsync -a src/ ~/other/; scp a.txt me@example.com:x; scp me@x.example:a.txt .
        "#,
    );
}

#[test]
fn what_windows_has_for_administrators() {
    must_ask(
        Language::PowerShell,
        &r#"
        Get-AppxPackage x | Reset-AppxPackage        ## HERE
        Clear-Tpm                                    ## HERE
        Disable-ComputerRestore -Drive 'C:\'         ## HERE
        Remove-SmbShare -Name x -Force               ## HERE
        certutil -user -delstore My x                ## HERE
        manage-bde -forcerecovery C:                 ## HERE
        pnputil /delete-driver oem1.inf              ## HERE
        Remove-DbaDatabase -SqlInstance x -Database y ## on a server
        Publish-AzWebApp -Name x -ArchivePath a.zip  ## online
        "#
        .replace("HERE", "isn't part of the project"),
    );
    must_not_ask(
        Language::PowerShell,
        r#"
        Get-AppxPackage x; Get-Tpm; Get-SmbShare; certutil -hashfile a.txt SHA256; manage-bde -status
        pnputil /enum-drivers; Get-BitLockerVolume; Clear-DnsClientCache; Remove-Printer -Name x
        "#,
    );
}

/// On a Mac, the ones from Homebrew have a `g` in front.
#[test]
fn one_program_can_have_several_names() {
    must_ask(
        Language::Bash,
        r#"
        grm -rf ~/other                              ## `grm` deletes
        gfind ~/other -name '*.x' -exec grm {} +     ## outside the project
        bfs ~/other -name '*.x' -delete              ## outside the project
        fdfind -e x . ~/other -x rm                  ## outside the project
        gsed -i s/a/b/ ~/a.txt                       ## outside the project
        gtimeout 5 rm -rf ~/other                    ## outside the project
        7zz d ~/a.7z x                               ## outside the project
        vc --prod                                    ## online
        ntl deploy --prod                            ## online
        "#,
    );
    must_not_ask(
        Language::Bash,
        "gfind . -name x; gsed s/a/b/ ~/a.txt; gls ~/other; vc; ntl deploy; go test ./...; gcc a.c",
    );
}
