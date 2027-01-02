//! Commands that are part of everyday work and take nothing away for good. Whoever has to allow these
//! again and again soon allows everything.

use std::{fs, path::Path};

use super::{
    super::{project, read_settings},
    *,
};

/// Names of somebody's own scripts and tasks only say what they could do.
#[test]
fn names_that_say_it_isnt_the_real_thing() {
    must_not_ask(
        Language::Bash,
        r#"
        npm run release:notes; npm run release:changelog; pnpm release:version
        npm run deploy:dryrun; npm run deploy:validate; npm run deploy:diff; yarn deploy:local
        make deploy-status; make publishLocal; ./gradlew publishToMavenLocal; just deploy-logs
        task deploy:diff; turbo run release-notes; gh workflow run release-drafter.yml
        DRY_RUN=1 ./scripts/deploy.sh; make deploy DRY_RUN=1; DRYRUN=true npm run deploy
        ./deploy.sh --check; ./deploy.sh --version; ./deploy.sh -h; ./deploy.sh status
        ./scripts/release.sh --plan; make deploy --version
        "#,
    );
    must_ask(
        Language::Bash,
        r#"
        npm run release:latest                       ## sounds like it publishes
        npm run deploy:docs                          ## sounds like it puts something online
        DRY_RUN=0 ./deploy.sh                        ## sounds like it puts something online
        DRY_RUN= ./deploy.sh                         ## sounds like it puts something online
        make status deploy                           ## sounds like it puts something online
        ./deploy.sh production status                ## sounds like it puts something online
        DRY_RUN=1 npm publish                        ## publishes something
        npm run deployment:contest && make deploy    ## sounds like it puts something online
        "#,
    );
}

/// They only show how to use a program, or say that they don't want the rest.
#[test]
fn options_that_take_the_harm_away() {
    must_not_ask(
        Language::Bash,
        r#"
        kubectl delete -h; gh repo delete -h; cargo publish -h; terraform destroy -help
        aws s3 rm help; docker push --help; semantic-release --version; surge --version
        release-it --changelog; release-it --release-version; np --preview
        docker buildx build --push=false .; gh release create v1 --draft=true
        reboot --help; psql -h
        "#,
    );
    must_ask(
        Language::Bash,
        r#"
        shutdown -h now                              ## shuts the computer down
        shutdown -h                                  ## shuts the computer down
        psql -h db.example.com -c 'DROP TABLE a'     ## deletes data
        gh repo delete help                          ## on a server
        docker buildx build --push=true .            ## publishes something
        npm publish --tag help                       ## publishes something
        rsync -a --delete a/ me@host:b -h            ## only on the server
        "#,
    );
}

#[test]
fn registries_that_nobody_else_sees() {
    must_not_ask(
        Language::Bash,
        r#"
        twine upload -r testpypi dist/*; twine upload --repository=testpypi dist/*
        twine upload --repository-url https://test.pypi.org/legacy/ dist/*
        uv publish --publish-url https://test.pypi.org/legacy/
        docker push localhost:5000/app; docker push 192.168.1.5:5000/app:v1; docker push 10.0.0.7/app
        docker push registry.local:5000/a/b; docker push host.docker.internal:5000/app
        npm publish --registry http://verdaccio.lan:4873/
        npm_config_registry=http://localhost:4873 npm publish
        dotnet nuget push x.nupkg -s ./feed; dotnet nuget push x.nupkg --source /srv/feed
        curl -X DELETE https://shop.test/api/carts/1; curl -X DELETE http://api.localhost/x
        "#,
    );
    must_ask(
        Language::Bash,
        r#"
        twine upload dist/*                          ## publishes something
        twine upload dist/test.pypi.org.whl          ## publishes something
        docker push me/app.local                     ## publishes something
        docker push ghcr.io/me/app                   ## publishes something
        docker push 8.8.8.8:5000/app                 ## publishes something
        npm publish --userconfig .npmrc.local        ## publishes something
        npm_config_registry=https://npm.example.com npm publish ## publishes something
        dotnet nuget push x.nupkg -s https://api.nuget.org/v3/index.json ## publishes something
        curl -X DELETE http://192.168.1.5/files/1    ## on a server
        curl -X DELETE https://example.com/a.test    ## on a server
        "#,
    );
}

/// Only the folder that gets the same content as the other one loses something.
#[test]
fn syncs_have_a_direction() {
    must_not_ask(
        Language::Bash,
        r#"
        rclone sync remote:backup ./data; rclone sync a b
        aws s3 sync s3://bucket/x ./x --delete; aws s3 sync s3://bucket/x build --delete --exclude '*.log'
        gsutil -m rsync -r -d gs://bucket/x ./x
        azcopy sync "https://x.example/a?sv=1" ./x --delete-destination=true
        rsync -a --delete me@host:/srv/x/ ./x/
        aws s3 sync . s3://bucket/x; rclone copy a remote:b
        "#,
    );
    must_ask(
        Language::Bash,
        r#"
        rclone sync ./data remote:backup             ## only on the server
        rclone sync one:a two:b                      ## only on the server
        aws s3 sync . s3://bucket/x --delete         ## only on the server
        aws s3 sync . s3://bucket/x --exclude 'a/*' --delete ## only on the server
        aws s3 sync s3://a/x s3://b/x --delete       ## only on the server
        gsutil -m rsync -r -d ./x gs://bucket/x      ## only on the server
        rclone sync remote:backup ~/other            ## outside the project
        aws s3 sync s3://bucket/x ~/other --delete   ## outside the project
        rsync -a --delete me@host:/srv/x/ ~/other/   ## outside the project
        "#,
    );
}

#[test]
fn clusters_on_this_computer() {
    let ask = |context: &str, command: &str| {
        let settings = format!("apiVersion: v1\ncurrent-context: {context}\nkind: Config\n");
        let file = Path::new(HOME).join(".kube").join("config");
        with_situation(&everything_exists, Language::Bash, |it| {
            let it = Situation {
                read: &|path| (path == file).then(|| settings.clone()),
                ..*it
            };
            why_ask(command, &it)
        })
    };
    for context in ["docker-desktop", "minikube", "kind-dev", "\"k3d-x\""] {
        for command in [
            "kubectl delete pod x",
            "helm uninstall x",
            "kubectl exec x -- rm -rf /data",
        ] {
            assert_eq!(ask(context, command), None, "{context}: {command}");
        }
        for command in [
            "kubectl --context prod delete pod x",
            "kubectl --kubeconfig prod.yaml delete pod x",
            "helm --kube-context prod uninstall x",
            "kubectl config use-context prod; kubectl delete pod x",
            "kubectx prod && helm uninstall x",
            "KUBECONFIG=prod.yaml kubectl delete pod x",
            "ssh me@host kubectl delete pod x",
        ] {
            assert!(ask(context, command).is_some(), "{context}: {command}");
        }
    }
    for context in ["prod", "arn:aws:eks:x:cluster/kind", ""] {
        assert!(ask(context, "kubectl delete pod x").is_some(), "{context}");
    }
    let chosen = "kubectl config use-context kind-dev && kubectl delete pod x";
    assert_eq!(ask("prod", chosen), None);
}

/// A text can say anything.
#[test]
fn queries_that_only_mention_it() {
    must_not_ask(
        Language::Bash,
        r#"
        gh api graphql -f query='mutation { addComment(input: {body: "deleteIssue: I deleted it"}) { id } }'
        gh api graphql -f query='mutation { addComment(input: {body: "a \"deleteIssue\" b"}) { deletedAt } }'
        "#,
    );
    must_ask(
        Language::Bash,
        r#"
        gh api graphql -f query='mutation($id: ID!) { deleteIssue(input: {issueId: $id}) { clientMutationId } }' ## on a server
        gh api graphql -f query='mutation { a: addComment(input: {body: "x"}) { id } b: deleteRef(input: {id: "y"}) { id } }' ## on a server
        "#,
    );
}

/// What comes back by itself, what still has a copy, and what's only a link.
#[test]
fn nothing_is_lost_with_these() {
    must_not_ask(
        Language::Bash,
        r#"
        rm -rf ~/.npm/_cacache; rm -rf ~/.cache/pip ~/.cache/uv/*; rm -rf ~/.gradle/caches/8.5
        rm -rf ~/.nuget/packages/foo; rm -rf ~/Library/Developer/Xcode/DerivedData/*
        rm -rf ~/.cargo/registry/src
        sed -i.new 's/a/b/' ~/a.txt; sed --in-place=.new 's/a/b/' ~/b.txt
        perl -i.new -pe 's/a/b/' ~/a.txt; perl -pi.new -e 's/a/b/' ~/b.txt
        ln -sf ~/x/new ~/.local/bin/tool-link; ln -sfn releases/2 ~/app/current-link
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        r#"
        Remove-Item ~\AppData\Local\npm-cache -Recurse -Force; rm ~\.nuget\packages\foo -r
        New-Item -ItemType SymbolicLink -Path ~\bin\tool-link -Target x -Force
        "#,
    );
    must_ask(
        Language::Bash,
        r#"
        rm -rf ~/.cache                              ## outside the project
        rm -rf ~/.npm                                ## outside the project
        rm -rf ~/.cache/pipeline                     ## outside the project
        rm -rf ~/.cache/pip/../../Documents          ## outside the project
        ln -sf x ~/notes.txt                         ## outside the project
        sed -i 's/a/b/' ~/notes.txt                  ## outside the project
        perl -pi -e 's/a/b/' ~/notes.txt             ## outside the project
        sed -i.bak 's/a/b/' ~/notes.txt              ## notes.txt.bak`, which is outside the project
        mv ~/x ~/.cache/pip                          ## outside the project
        "#,
    );
    if cfg!(windows) {
        must_not_ask(
            Language::PowerShell,
            r"Remove-Item C:\temp\today -Recurse; rm /tmp/today.txt; rm C:\Temp\a\today -r",
        );
        must_ask(
            Language::PowerShell,
            r"
            Remove-Item C:\temp\x -Recurse               ## outside the project
            Remove-Item C:\temp -Recurse                 ## outside the project
            Remove-Item C:\temperature\today -Recurse    ## outside the project
            ",
        );
    }
}

/// Skills have programs of their own, and somebody may want a copy of all of them.
#[test]
fn own_settings_can_be_read() {
    must_not_ask(
        Language::Bash,
        r#"
        tar -czf backup.tgz ~/.copilot/skills; tar czf backup.tgz -C ~ .copilot
        zip -r skills.zip ~/.copilot/skills; 7z a skills.7z ~/.copilot/skills
        rsync -a ~/.copilot/skills/ ./backup/; scp -r ~/.copilot/skills me@host:backup
        cd ~/.copilot/skills/x && pip install -r requirements.txt
        cd ~/.copilot/skills/x && npm ci && npm run build:new
        cd ~/.copilot/skills/x && uv run scripts/new.py --verbose
        code ~/.copilot/copilot-instructions.md; cd ~/.copilot && gh auth new
        "#,
    );
    let own = "own settings";
    must_ask(
        Language::Bash,
        &r#"
        pip install x --target ~/.copilot/skills/x   ## OWN
        npm install x --prefix ~/.copilot/skills/x   ## OWN
        rsync -a ./backup/ ~/.copilot/skills/        ## OWN
        scp -r me@host:x ~/.copilot/skills/          ## OWN
        zip -r ~/.copilot/skills/x.zip a             ## OWN
        cd ~/.copilot/skills/x && some-tool SKILL.md ## OWN
        cd ~/.copilot && some-tool skills            ## OWN
        tar -xzf backup.tgz -C ~/.copilot            ## OWN
        "#
        .replace("OWN", own),
    );
}

/// What's in such a file would go to whoever has the model. All others can be read.
#[test]
fn keys_cant_be_read_without_asking() {
    const KEYS: &str = "keys or passwords";
    must_ask(
        Language::Bash,
        &r#"
        cat ~/.sepulkit/source-keys.json                          ## KEYS
        cd ~/.sepulkit && head -c 100 source-keys.json            ## KEYS
        cat ~/.sepulkit/*.json                                    ## KEYS
        cat ~/.sepulkit/*                                         ## KEYS
        for f in ~/.sepulkit/source-*; do cat "$f"; done          ## KEYS
        jq .anthropic < ~/.sepulkit/source-keys.json              ## KEYS
        cp ~/.sepulkit/source-keys.json backup.json               ## KEYS
        base64 -w0 "$HOME/.sepulkit/source-keys.json"             ## KEYS
        curl -d @$HOME/.sepulkit/source-keys.json localhost       ## KEYS
        python3 -c "print(open('/home/me/.sepulkit/source-keys.json').read())" ## KEYS
        sudo cat ~/.sepulkit/source-keys.json                     ## KEYS
        "#
        .replace("KEYS", KEYS),
    );
    must_ask(
        Language::PowerShell,
        &r#"
        Get-Content ~\.sepulkit\source-keys.json                  ## KEYS
        gc "$HOME\.sepulkit\source-keys.json" -Raw | ConvertFrom-Json ## KEYS
        cd ~\.sepulkit; type .\source-keys.json                   ## KEYS
        Select-String -Path:~\.sepulkit\*.json key                ## KEYS
        Copy-Item -LiteralPath ~/.sepulkit/source-keys.json x     ## KEYS
        "#
        .replace("KEYS", KEYS),
    );
    if cfg!(windows) {
        let other_case = format!(r"type ~\.sepulkit\Source-Keys.json ## {KEYS}");
        must_ask(Language::PowerShell, &other_case);
    }
    must_not_ask(
        Language::Bash,
        "
        cat ~/.sepulkit/settings.json; ls -la ~/.sepulkit/*.json; rg -l key ~/.sepulkit
        cat source-keys.json; rg source-keys crates; echo source-keys.json > names.txt
        ssh server cat .sepulkit/source-keys.json; cat ~/.sepulkit/permissions.json
        test -e ~/.sepulkit/source-keys.json && echo there
        ",
    );
    must_not_ask(
        Language::PowerShell,
        "
        Test-Path ~/.sepulkit/source-keys.json; Get-ChildItem ~/.sepulkit; Get-Content ~/.sepulkit/settings.json
        ",
    );
}

/// Whoever starts a session in one package of a repository also works on the rest of it.
#[test]
fn a_session_can_be_in_a_part_of_a_repository() {
    let folder = tempfile::tempdir().unwrap();
    let root = crate::paths::real(folder.path()).unwrap();
    let package = root.join("shop").join("packages").join("web");
    fs::create_dir_all(&package).unwrap();
    fs::create_dir(root.join("shop").join(".git")).unwrap();
    let start = Start::of(&|_| None);
    let of = |trusted: Option<&Path>| project(&package, trusted, &start);
    assert_eq!(of(None), package);
    assert_eq!(of(Some(&package)), package);
    assert_eq!(of(Some(&root.join("shop").join("packages"))), package);
    assert_eq!(of(Some(&root.join("shop"))), root.join("shop"));
    assert_eq!(of(Some(&root)), root.join("shop"));
    // A repository for the whole home folder doesn't make one project of it.
    let home = root.join("shop").join("packages");
    let start = Start::of(&|name| {
        (name == "USERPROFILE" || name == "HOME").then(|| home.to_string_lossy().into())
    });
    assert_eq!(project(&package, Some(&root), &start), package);

    let session = Path::new(HOME).join("project").join("packages").join("web");
    let ask = |command: &str| {
        with_situation(&everything_exists, Language::Bash, |it| {
            let it = Situation {
                session: &session,
                folder: &session,
                ..*it
            };
            why_ask(command, &it)
        })
    };
    assert_eq!(ask("rm -rf dist ../../node_modules ../api/dist"), None);
    for (command, expected) in [
        ("rm -rf ../web", "the whole project"),
        ("rm -rf ..", "the whole project"),
        ("rm -rf ../../.git", "the project's history"),
        ("rm -rf ../../../other", "outside the project"),
    ] {
        let reason = ask(command).unwrap_or_default();
        assert!(reason.contains(expected), "{command}: {reason}");
    }
}

#[test]
fn settings_are_only_read_from_ordinary_files() {
    let folder = tempfile::tempdir().unwrap();
    let root = crate::paths::real(folder.path()).unwrap();
    let file = root.join("config");
    fs::write(&file, "a").unwrap();
    assert_eq!(read_settings(&root, &file).as_deref(), Some("a"));
    assert_eq!(read_settings(&root, &root), None);
    assert_eq!(read_settings(&root, &root.join("new")), None);
    if cfg!(windows) {
        let away = Path::new(r"\\nobody.invalid\share\config");
        assert_eq!(read_settings(&root, away), None);
    }
}

/// A day of work, more or less.
#[test]
fn everyday_work() {
    must_not_ask(
        Language::Bash,
        r#"
        git status && git add -A && git commit -m "Fix the build" && git push
        git fetch --prune && git rebase origin/main && git push -u origin feature
        git stash && git pull && git stash pop; git branch -D old; git clean -fdx
        git checkout -- . && git reset --hard origin/main; git worktree add ../new x
        rm -rf node_modules dist .next && npm ci && npm run build && npm test
        rm -rf target; cargo build --release && cargo test; cargo install --path .
        find . -name '*.pyc' -delete; find . -name node_modules -prune -exec rm -rf {} +
        docker compose up -d && docker compose logs -f app; docker compose down
        docker build -t app . && docker run --rm app; docker system prune -f; docker rm -f app
        python -m venv .venv && . .venv/bin/activate && pip install -e .[dev] && pytest -q
        terraform init && terraform plan; kubectl get pods -A; kubectl apply -f k8s/; helm template x
        gh pr create --fill; gh pr view --web; gh run watch; gh issue close 5; gh release view v1
        curl -fsSL https://example.com/x.sh -o /tmp/x.sh && cat /tmp/x.sh
        curl -X POST https://api.example.com/items -d '{"a": 1}'
        ssh me@host 'systemctl status app && tail -100 /var/log/app.log'
        scp build.tgz me@host:/srv/app/; rsync -avz dist/ me@host:/srv/app/
        psql "$DATABASE_URL" -c 'SELECT count(*) FROM users'; sqlite3 dev.db '.tables'
        redis-cli flushall; psql -c 'DROP TABLE a'; createdb app; mysql app < dump.sql
        tmp=$(mktemp -d) && cp -r src "$tmp" && rm -rf "$tmp"
        sudo apt-get install -y jq; brew upgrade; sudo systemctl restart nginx; kill -9 1234
        sudo apt remove x; brew uninstall x; snap remove x; mail; sudo ufw status; atq; at -l
        kubectl replace -f x.yaml; az deployment group create -g x -f x.bicep; defaults read x
        alembic downgrade -1; python manage.py migrate; npx drizzle-kit push; sqlx database create
        for f in *.txt; do mv "$f" "${f%.txt}.md"; done; sed -i 's/a/b/' src/*.rs
        node -e "console.log(require('./package.json').version)"
        python3 - <<EOF⏎import json⏎print(json.load(open('package.json'))['name'])⏎EOF
        echo 'export A=1' >> ~/.bashrc; mkdir -p ~/bin && cp tool ~/bin/new; chmod +x ~/bin/new
        tar -xzf x.tgz && cd x && ./configure && make -j8 && make install PREFIX=$PWD/out
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        r#"
        git status; git add -A; git commit -m "Fix the build"; git push
        Remove-Item node_modules, dist -Recurse -Force -ErrorAction SilentlyContinue; npm ci; npm test
        Get-ChildItem -Recurse -Include bin, obj -Directory | Remove-Item -Recurse -Force
        Get-ChildItem -Recurse -Filter *.log | Where-Object { $_.Length -eq 0 } | Remove-Item
        dotnet build; dotnet test; dotnet publish -c Release -o out; dotnet nuget add source x
        $env:PATH = "C:\x;$env:PATH"; $env:A = '1'; [Environment]::SetEnvironmentVariable('A', '1')
        Get-Process node | Stop-Process -Force; Stop-Process -Id 1234; taskkill /f /im node.exe
        Start-Process notepad; Start-Job { npm test } | Receive-Job -Wait
        Set-Content a.txt 'x'; Add-Content a.txt 'y'; 'z' > b.txt; Copy-Item a.txt b.txt -Force
        $x = Get-Content a.json | ConvertFrom-Json; $x | ConvertTo-Json | Set-Content a.json
        Invoke-WebRequest https://example.com/a.zip -OutFile a.zip; Expand-Archive a.zip . -Force
        Invoke-RestMethod https://api.example.com/items -Method Post -Body '{}'
        New-Item -ItemType Directory -Force out | Out-Null; Move-Item a.txt out\ -Force
        if (Test-Path dist) { Remove-Item dist -Recurse -Force } else { 'nothing' }
        foreach ($f in Get-ChildItem *.txt) { Rename-Item $f ($f.BaseName + '.md') }
        cmd /c "rmdir /s /q node_modules 2>nul & npm ci"; wsl ls -la; wsl -- rm -rf ./build
        try { npm run build } catch { Write-Error $_; exit 1 } finally { Pop-Location }
        (Get-Item a.txt).Delete(); [IO.File]::WriteAllText("$PWD\a.txt", 'x')
        reg query HKCU\Software\X; Get-ItemProperty HKCU:\Software\X; winget install x
        "#,
    );
}
