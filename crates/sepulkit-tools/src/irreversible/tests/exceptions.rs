//! What looks like one of the harmless cases, but isn't. An exception may only look at the one argument
//! that decides, and not at any that happens to fit.

use std::path::Path;

use super::*;

/// Files with rights and instructions are special, also for programs that hardly ever do any harm.
#[test]
fn own_settings_are_never_part_of_an_exception() {
    must_ask(
        Language::Bash,
        &r#"
        sed -i.new 's/a/b/' ~/.sepulkit/permissions.json ## OWN
        perl -i.new -pe 's/a/b/' ~/.sepulkit/permissions.json ## OWN
        gh repo clone x/y ~/.copilot/skills/new      ## OWN
        gh release download -D ~/.copilot/skills/x   ## OWN
        docker cp app:/x.md ~/.copilot/copilot-instructions.md ## OWN
        make install PREFIX=~/.copilot/skills/x      ## OWN
        go build -o ~/.copilot/skills/x/tool .       ## OWN
        npm run gen -- ~/.copilot/skills/x/SKILL.md  ## OWN
        tar --strip-components=1 -xzf x.tgz -C ~/.copilot/skills/x ## OWN
        tar xzf x.tgz --directory=$HOME/.copilot/skills/x ## OWN
        rsync -a ./x/ ~/.copilot/skills/ --exclude node_modules ## OWN
        rsync -a --remove-source-files ~/.copilot/skills/ ./x/ ## OWN
        zip -rm x.zip ~/.copilot/skills              ## OWN
        cd ~/.copilot/skills && ln -s ~/x new        ## OWN
        cd ~/.copilot/skills && gh repo clone x/y    ## OWN
        cd ~/.copilot/skills && docker cp app:/x .   ## OWN
        cd ~/.copilot/skills/x && curl -LO https://x.example/SKILL.md ## OWN
        cd ~/.copilot/skills/x && wget https://x.example/SKILL.md ## OWN
        docker run --rm -v ~/.copilot/skills:/skills some/image ## OWN
        sed -i -e's/a/b/' ~/.sepulkit/permissions.json ## OWN
        sed -i --expression='s/a/b/' ~/.sepulkit/permissions.json ## OWN
        sed -i -fx.sed ~/.sepulkit/permissions.json  ## OWN
        cp -rn ./skill ~/.copilot/skills/            ## OWN
        cd ~ && gh repo clone x/y .copilot/skills/new ## OWN
        cd ~ && docker cp app:/x.md .copilot/copilot-instructions.md ## OWN
        cd ~/.copilot && pip install x --target skills/x ## OWN
        grep -rl a ~/.copilot/skills | xargs sed -i 's/a/b/' ## OWN
        cd ~/.copilot/skills && rsync -a ~/project/skill/ newskill ## OWN
        cd ~/.copilot/skills && scp -r me@host:skill newskill ## OWN
        cd ~/.copilot/skills/x && patch -p1 < x.patch ## OWN
        7z x x.zip -o$HOME/.copilot/skills           ## OWN
        rsync -a .copilot ~/                         ## OWN
        rsync -aR .copilot/skills/x ~/               ## OWN
        docker build -o type=local,dest=$HOME/.copilot/skills/newskill . ## OWN
        "#
        .replace("OWN", "own settings"),
    );
    must_ask(
        Language::PowerShell,
        r#"
        cd ~\.copilot\skills; robocopy $HOME\project\skill newskill /E ## own settings
        cd ~\.copilot\skills; xcopy $HOME\project\skill newskill /e /i ## own settings
        [IO.Directory]::CreateDirectory("$HOME\.copilot\skills\new") ## own settings
        gci ~\.copilot\skills -r *.md | sls foo -List | % { 'a' | sc $_.Path } ## own settings
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        pip install -r ~/.copilot/skills/x/requirements.txt; pytest ~/.copilot/skills/x/tests
        docker cp ~/.copilot/skills app:/x; gh pr create --body-file ~/.copilot/skills/x/pr.md
        tar -C ~/.copilot -czf skills.tgz skills; tar -tf x.tgz; 7z a
        cd ~/.copilot/skills/x && sleep 5 && git add -A && git commit -m new && git push
        cd ~/.copilot/skills/x && rsync -a . me@host:x; docker run -v ~/.copilot/skills:/x:ro y
        cd ~/.copilot/skills/x && curl -s https://x.example/a | grep new; which node
        cd ~/.copilot/skills/x && pkill newserver; go run ~/.copilot/skills/x/a.go
        docker build --file=$HOME/.copilot/skills/x/Dockerfile .; cp -rn a b
        cd ~/.copilot/skills/x && docker build -t app . && cargo build --target x86_64-pc-windows-msvc
        rsync -a ~/.copilot/skills/ ./backup/; scp ~/.copilot/skills/x/SKILL.md me@host:x
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        r"
        robocopy $HOME\.copilot\skills .\backup /E; xcopy $HOME\.copilot\skills .\backup /e /i
        Compress-Archive $HOME\.copilot\skills skills.zip; findstr /s foo $HOME\.copilot\skills\*.md
        ",
    );
}

/// The value of an option can look like a place.
#[test]
fn syncs_know_where_they_go() {
    must_ask(
        Language::Bash,
        r#"
        rsync -a --delete --chown www-data:www-data dist/ me@host:/var/www/ ## only on the server
        rsync -a --delete -e "ssh -o ProxyCommand='ssh -W %h:%p x'" ./dist/ me@host:/srv/ ## only on the server
        rsync -a --delete --unknown some:thing ./dist/ me@host:/srv/ ## only on the server
        rsync -a --delete -essh ./dist/ me@host:/srv/ ## only on the server
        aws --endpoint-url https://x.example s3 sync ./dist s3://site --delete ## only on the server
        aws --unknown x s3 sync ./dist s3://site --delete ## only on the server
        rclone --config rclone.conf sync ./data remote:backup ## only on the server
        rclone --unknown x sync ./data remote:backup ## only on the server
        rsync -a --delete me@host:/srv/x/ ~/other/ --unknown new ## outside the project
        rsync -a dist/ me@host:/srv/ --delete        ## only on the server
        rsync -a --delete dist/ root@example.com:/var/www/localhost/htdocs/ ## only on the server
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        rsync -a --delete me@host:/srv/x/ --exclude node_modules ./x/
        rsync -a --delete me@host:/srv/x/ me@host:/srv/y/ ./x/
        rsync -av --delete ~/.config ~/.bashrc ~/notes.txt ./backup/
        rsync -a --delay-updates dist/ me@host:/srv/; rsync -a --delete dist/ me@localhost:/srv/
        rclone --config rclone.conf sync remote:backup ./data
        "#,
    );
}

/// The history of the project is only left out if `.git` itself is.
#[test]
fn a_sync_can_take_the_history_away() {
    for (language, commands) in [
        (
            Language::Bash,
            r"
            rsync -a --delete --exclude-from=.gitignore ../template/ ./ ## the project's history
            rsync -a --delete --exclude .github ../template/ ./ ## the project's history
            ",
        ),
        (
            Language::PowerShell,
            r"robocopy ..\template . /MIR /XD .github ## the project's history",
        ),
    ] {
        must_ask(language, commands);
    }
    must_not_ask(
        Language::Bash,
        r"
        rsync -a --delete --exclude .git ../template/ ./; rsync -a --delete --exclude=/.git/ ../x/ ./
        rsync -a --delete --exclude='.git*' ../template/ ./
        ",
    );
    must_not_ask(
        Language::PowerShell,
        r"robocopy ..\template . /MIR /XD node_modules .git",
    );
}

/// All that's named has to be private, and nothing else counts.
#[test]
fn a_private_address_can_be_about_something_else() {
    must_ask(
        Language::Bash,
        r#"
        docker buildx build --push -t registry.local:5000/app:1 -t ghcr.io/me/app:1 . ## publishes
        docker buildx build --push --build-arg HTTP_PROXY=http://10.1.2.3:3128 -t me/app . ## publishes
        docker buildx build --push --build-arg HTTP_PROXY=http://localhost:3128 -t me/app . ## publishes
        docker -H tcp://10.0.0.5:2375 push ghcr.io/me/app ## publishes
        npm publish --registry https://registry.npmjs.org --https-proxy http://proxy.lan:3128 ## publishes
        npm publish --registry https://registry.npmjs.org --https-proxy http://localhost:3128 ## publishes
        npm_config_registry=http://localhost:4873; npm publish ## publishes
        gh repo delete me/shop.test --yes            ## on a server
        curl -x http://localhost:8080 -X DELETE https://api.example.com/x ## on a server
        terraform apply -auto-approve -var origin=http://localhost:3000 ## changes things in the cloud
        terraform destroy -auto-approve -var origin=http://localhost:3000 ## on a server
        ansible-playbook -i prod site.yml -e db_host=localhost ## changes other computers
        vercel --prod --build-env API=http://localhost:3000 ## puts something online
        restic -r rest:http://localhost:8000/ forget --prune ## deletes backups
        dotnet nuget push bin/Release/x.nupkg        ## publishes
        nuget push out/x.nupkg; choco push pkg/x.nupkg ## publishes
        gem push x.gem --http-proxy http://localhost:3128 ## publishes
        mvn -B deploy -Dhttps.proxyHost=127.0.0.1    ## publishes
        cargo publish --config http.proxy=http://localhost:3128 ## publishes
        npm unpublish x --https-proxy http://localhost:3128 ## on a server
        curl -x http://localhost:8080 -X DELETE api.example.com/x ## on a server
        make deploy ENV=prod REDIS_HOST=localhost    ## sounds like it puts something online
        ./deploy.sh --env prod --redis-host localhost ## sounds like it puts something online
        ./deploy.sh prod --db localhost              ## sounds like it puts something online
        make deploy ENV=prod HOSTS_FILE=local        ## sounds like it puts something online
        ./deploy.sh --env prod --origin http://localhost:3000 ## sounds like it puts something online
        podman push localhost/app:latest quay.io/me/app:latest ## publishes
        podman push quay.io/me/app                   ## publishes
        oras cp localhost:5000/a ghcr.io/me/a        ## publishes
        docker buildx build -t ghcr.io/me/app -o type=registry . ## publishes
        docker buildx build -t ghcr.io/me/app --output type=image,push=true . ## publishes
        docker build -t ghcr.io/me/app --output=type=registry . ## publishes
        http DELETE api.example.com/x callback=http://localhost:3000 ## on a server
        curl -X DELETE https://api.example.com/x -d callback=http://localhost:3000 ## on a server
        curl -X DELETE https://api.example.com/x -H 'Origin: http://localhost:3000' ## on a server
        curl -X DELETE https://api.example.com/x http://localhost:3000/y ## on a server
        wget --method=DELETE https://api.example.com/x --referer http://localhost ## on a server
        http --proxy http:http://localhost:8080 DELETE api.example.com/x ## on a server
        curl -so localhost -X DELETE https://api.example.com/x ## on a server
        npx changeset publish --registry http://localhost:4873 ## publishes
        ./deploy.sh --env prod --host 0.0.0.0        ## sounds like it puts something online
        ./deploy.sh prod local                       ## sounds like it puts something online
        ENV=local ./deploy.sh production             ## sounds like it puts something online
        ./deploy.sh --production --host localhost    ## sounds like it puts something online
        ENV=local gh workflow run deploy.yml         ## sounds like it puts something online
        LOCAL=1 ./deploy.sh prod                     ## sounds like it puts something online
        LOCAL=1 make deploy CLUSTER=prod             ## sounds like it puts something online
        ./deploy.sh --local prod                     ## sounds like it puts something online
        LOCAL=1 ./deploy.sh --build prod             ## sounds like it puts something online
        make deploy MODE=live HOST=localhost         ## sounds like it puts something online
        ./deploy.sh --force prod --registry localhost:5000 ## sounds like it puts something online
        make deploy CLUSTER=prod REGISTRY=localhost:5000 ## sounds like it puts something online
        gh workflow run deploy.yml -f local=true     ## sounds like it puts something online
        ./deploy.sh --dry-run false                  ## sounds like it puts something online
        mvn -Dargs deploy                            ## publishes
        ./gradlew -Plib publish; gradle -Pmodule=web publish ## publishes
        mysqladmin -uroot -psmith drop app           ## deletes data
        "#,
    );
    must_ask(
        Language::PowerShell,
        "irm https://api.example.com/x -Method Delete -Proxy http://localhost:8080 ## on a server",
    );
    must_not_ask(
        Language::PowerShell,
        r"
        irm http://localhost:3000/x -Method Delete -Proxy http://proxy.example:8080
        irm -Method Delete http://localhost:3000/x; .\deploy.ps1 -Local
        ",
    );
    must_not_ask(
        Language::Bash,
        r#"
        docker buildx build --push -t registry.local:5000/app:1 -t localhost:5000/app:1 .
        docker buildx build --push --build-arg X=https://example.com --tag=10.0.0.7/app .
        npm publish --registry=http://localhost:4873; gem push x.gem --host http://localhost:9292
        aws --endpoint-url http://localhost:4566 s3 rb s3://x; ./deploy.sh localhost
        curl -x http://localhost:8080 -X DELETE http://localhost:3000/x
        ansible-playbook -i localhost, site.yml; ansible-playbook -c local site.yml
        npm run deploy -- --url http://localhost:3000; helm push x.tgz oci://localhost:5000/charts
        cargo publish --index http://localhost:8000/index; make deploy HOST=localhost
        mvn deploy -DaltDeploymentRepository=a::default::http://localhost:8081/x
        oras push localhost:5000/a:v1 artifact.txt; docker push localhost:5000/a --platform linux/amd64
        curl --show-error --fail http://localhost:3000/x -X DELETE; curl -X DELETE localhost:3000/x
        AWS_ENDPOINT_URL=http://localhost:4566 aws s3 rb s3://x
        podman push app localhost:5000/app; podman push app 192.168.1.5:5000/app; podman push localhost:5000/a
        docker push --platform linux/amd64 localhost:5000/a; oras cp ghcr.io/me/a localhost:5000/a
        docker buildx build -t app -o type=local,dest=out .; docker buildx build -t app --output type=docker .
        docker buildx build -t localhost:5000/a -o type=registry .; ./deploy.sh local; make deploy ENV=local
        http DELETE localhost:3000/x name=a.b; http DELETE :3000/x; xh delete localhost:3000/x
        curl -X DELETE http://localhost:3000/x -d callback=https://example.com
        curl -sS -o out.json --request DELETE --url http://127.0.0.1:8080/x; wget --method=DELETE http://localhost/x
        npx nx release publish --registry=http://localhost:4873; hatch publish --repo test
        curl -so out.json -X DELETE http://localhost:3000/x --data-urlencode "name=a.b" -D headers.txt
        wget --method=DELETE -O out.json http://localhost:3000/x; http --session x.json DELETE localhost/x
        yarn deploy --network localhost; make deploy IMG=localhost:5000/controller:latest
        ./deploy.sh --local; ENV=local ./deploy.sh; podman push app docker-archive:app.tar
        LOCAL=1 ./deploy.sh; make deploy LOCAL=1; make deploy HOST=localhost NODE_ENV=production
        cargo publish -n; cargo publish -np app; ./deploy.sh --mode production --host localhost
        ENV=local ./deploy.sh --mode production
        dropdb -fU me app_test; oras push -du me localhost:5000/a:v1 a.txt
        oras push --username me localhost:5000/a:v1 a.txt
        "#,
    );
}

#[test]
fn only_the_name_of_the_cluster_says_which_one_it_is() {
    must_ask(
        Language::Bash,
        r#"
        kubectl delete ns kind-dev                   ## on a server
        kubectl config use-context kind-dev; helm push x.tgz oci://ghcr.io/me/charts ## publishes
        kubectl config use-context kind-dev; aws eks update-kubeconfig --name x; kubectl delete ns y ## on a server
        kubectl config use-context kind-dev; (kubectl config use-context prod); kubectl delete ns y ## on a server
        kubectl config use-context prod; bash -c 'kubectl delete ns y' ## on a server
        kubectl config use-context kind-dev; HELM_KUBECONTEXT=prod helm uninstall x ## on a server
        kubectl config use-context kind-dev; kubectl exec x -- git push -f ## can remove commits
        if a; then kubectl config use-context kind-dev; fi; kubectl delete ns y ## on a server
        kind create cluster --kubeconfig ./kc; kubectl delete ns y ## on a server
        kind create cluster; KUBECONFIG=~/.kube/prod.yaml kubectl delete ns y ## on a server
        kind create cluster; kubectl config set-context --current --cluster=prod; kubectl delete ns y ## on a server
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        kubectl --context kind-dev delete ns prod; helm uninstall x --kube-context=minikube
        kubectl -s http://localhost:8001 delete pod x
        kind create cluster --name dev && kubectl apply -f x && kubectl delete pod y
        (minikube start); helm uninstall x; kubectl exec x -- rm -rf /data
        minikube start; kubectl config set-context --current --namespace=dev; kubectl delete pod x
        kind create cluster --kubeconfig ./kc; KUBECONFIG=./kc kubectl delete ns y
        kind create cluster --kubeconfig kc; kubectl --kubeconfig kc delete ns y
        "#,
    );
}

/// Programs that aren't the real thing say so in one certain way.
#[test]
fn a_trial_has_to_be_one() {
    must_ask(
        Language::Bash,
        r#"
        ./deploy.sh --version 1.4.2                  ## sounds like it puts something online
        DRY_RUN=1⏎./deploy.sh production            ## sounds like it puts something online
        DRY_RUN=1 sudo ./deploy.sh                   ## sounds like it puts something online
        DRY_RUN=1 env -i ./deploy.sh                 ## sounds like it puts something online
        DRY_RUN=off ./deploy.sh                      ## sounds like it puts something online
        npm run deploy --check                       ## sounds like it puts something online
        npm run deploy --dry-run                     ## sounds like it puts something online
        make -Cinfra deploy                          ## sounds like it puts something online
        make deploy-diff deploy                      ## sounds like it puts something online
        turbo run test deploy                        ## sounds like it puts something online
        gh workflow run deploy.yml -f dry_run=false  ## sounds like it puts something online
        npm publish --dry-run false                  ## publishes
        npm run deploy:skip-tests                    ## sounds like it puts something online
        ./deploy-version.sh 1.2.3                    ## sounds like it puts something online
        gh workflow run publish-version.yml          ## sounds like it publishes something
        http DELETE https://api.example.com/users/5 -h ## on a server
        xh DELETE https://api.example.com/users/5 -h ## on a server
        poweroff -h                                  ## shuts the computer down
        flyway clean -url=jdbc:postgresql://x/shop -user=test ## deletes everything in the database
        dropdb testimonials                          ## deletes data
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        export DRY_RUN=1; ./deploy.sh; DRY_RUN=1 sudo -E ./deploy.sh; sudo DRY_RUN=1 ./deploy.sh
        npm run deploy -- --dry-run; npm run deploy -- --check; pnpm run deploy --dry-run
        npm run test deploy; npm run deploy --help; make -n deploy; make -Cinfra -n deploy
        gh workflow run deploy.yml -f dry_run=true; turbo run test lint
        dropdb app_test; dropdb testing; flyway clean -url=jdbc:postgresql://localhost/app_test
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        r".\deploy.ps1 -DryRun; .\deploy.ps1 -WhatIf",
    );
}

/// After `&&`, a command only runs if the shell has found its folder.
#[test]
fn a_folder_that_has_to_be_there() {
    must_not_ask_where(
        &little_exists,
        Language::Bash,
        r#"
        cd gone && rm -rf *; cd gone && rm -rf * && cd ..
        [ -d gone ] && cd gone && rm -rf *
        [ -d a ] && cd a && rm -rf * || echo no
        for x in gone away; do cd $x && rm -rf * && cd ..; done
        pushd gone > /dev/null && rm -rf * && popd
        if cd gone; then rm -rf *; fi
        cp -r template gone && cd gone && rm -rf .git
        gh repo clone x/template gone && cd gone && rm -rf .git
        npm run build; cd gone; rm -rf *; command mkdir gone; cd gone; rm -rf *
        "#,
    );
    must_not_ask_where(
        &little_exists,
        Language::PowerShell,
        r#"
        Set-Location gone && Remove-Item * -Recurse -Force
        mkdir gone; Set-Location gone; Remove-Item * -Recurse -Force
        cmd /c "cd gone && del /q *"
        "#,
    );
    must_ask_where(
        &little_exists,
        Language::Bash,
        r#"
        cd gone || true; rm -rf *                    ## the whole project
        cd gone; ls && rm -rf *                      ## the whole project
        ! cd gone && rm -rf *                        ## the whole project
        if ! cd gone; then rm -rf *; fi              ## the whole project
        if [ ! -d gone ]; then cd gone; rm -rf *; fi ## the whole project
        cd gone || return 1⏎rm -rf *                ## the whole project
        cd gone || (echo no; exit 1)⏎rm -rf *       ## the whole project
        node -v; cd gone; rm -rf *                   ## the whole project
        pwd; docker ps; cd "$(pwd)/gone"; rm -rf *   ## the whole project
        cd my folder; rm -rf *                       ## the whole project
        cd other || cd ~/other && rm -rf *           ## outside the project
        cp -r x ~/other/gone && cd ~/other/gone && rm -rf ../a ## outside the project
        cd gone && npm run build⏎rm -rf *           ## the whole project
        cd gone⏎git pull || exit 1⏎rm -rf *        ## the whole project
        build() { cd gone || return 1; npm run build; }; build; rm -rf * ## the whole project
        for x in 1 2; do [ -d gone ] || break; done; cd gone; rm -rf * ## the whole project
        clean() { cd gone; rm -rf *; }; set -e; clean || echo no ## the whole project
        set -e⏎x=$(cd gone; rm -rf *)               ## the whole project
        set -e⏎cd gone 2>/dev/null || true⏎rm -rf * ## the whole project
        if [ -n "$CLEAN" ]; then cd gone; rm -rf *; fi ## the whole project
        if cd gone; then ls; fi; rm -rf *            ## the whole project
        "#,
    );
    must_ask_where(
        &little_exists,
        Language::PowerShell,
        r#"
        cmd /c "cd gone & del /q *"                  ## the whole project
        cmd /c "cd gone && dir & del /q *"           ## the whole project
        Set-Location gone && ls; Remove-Item * -Recurse -Force ## the whole project
        try { cd gone -ErrorAction Stop } catch { 'no' }; Remove-Item * -Recurse ## the whole project
        if ($clean) { cd gone; Remove-Item * -Recurse } ## the whole project
        if (!(Test-Path gone)) { cd gone; Remove-Item * -Recurse } ## the whole project
        Get-Location; Set-StrictMode -Version Latest; cd gone; Remove-Item * -Recurse ## the whole project
        "#,
    );
}

/// What other processes do has no effect on the shell.
#[test]
fn only_the_shell_itself_goes_somewhere() {
    must_ask(
        Language::Bash,
        r#"
        cd build | cat; rm -rf *                     ## the whole project
        cd build & rm -rf *                          ## the whole project
        cd build && ls & rm -rf *                    ## the whole project
        cd build | rm -rf *                          ## the whole project
        read D < a.txt | rm -rf "$D/"*               ## outside the project
        sudo cd build; rm -rf *                      ## the whole project
        find . -name x -exec cd build \;; rm -rf *   ## the whole project
        popd; rm -rf *                               ## the whole project
        echo a | read D; rm -rf "$D/"*               ## outside the project
        ls | while read x; do D=$x; done; rm -rf "$D/"* ## outside the project
        export DRY_RUN=1 & ./deploy.sh               ## sounds like it puts something online
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        cd build && ls | cat; rm -rf *
        cd build && f() { ls; } && rm -rf *; if [ -n "$D" ]; then cd "$D"; fi; rm -rf dist
        a && cd ~/other || rm -rf dist; cd - && cd build || exit 1; rm -rf *
        D=; pushd "$D"; rm -rf dist; cd "$D"; rm -rf dist
        npm run dev & cd build; rm -rf *; kill %1
        pushd build; rm -rf *; popd; ls | while read x; do rm -rf "out/$x"; done
        command cd build; rm -rf *
        time cd build; rm -rf *
        kind create cluster | tee a.log; kubectl delete ns y
        "#,
    );
}

/// Whoever wants to be sure looks at the case in which it hasn't.
#[test]
fn what_may_not_have_happened_is_no_excuse() {
    must_ask(
        Language::Bash,
        r#"
        if [ "$1" = -n ]; then F=--dry-run; fi⏎npm publish ${F:-} ## publishes
        grep -q x y && F=--dry-run; npm publish $F   ## publishes
        $DRY && F=--dry-run; npm publish $F          ## publishes
        if [ -n "$X" ]; then export npm_config_registry=http://localhost:4873; fi; npm publish ## publishes
        if [ -n "$X" ]; then export DRY_RUN=1; fi; ./deploy.sh ## sounds like it puts something online
        if [ -n "$X" ]; then RUN=echo; fi; $RUN rm -rf ~/other ## outside the project
        [ -n "$X" ] && export AWS_ENDPOINT_URL=http://localhost:4566; aws s3 rb s3://x ## on a server
        [ "$X" = prod ] || kubectl config use-context minikube; helm uninstall x ## on a server
        grep -q kind x && kubectl config use-context kind-dev; helm uninstall x ## on a server
        command -v kind && export KUBECONFIG=./kc; kubectl delete ns y ## on a server
        while [ $# -gt 0 ]; do case $1 in -n) F=--dry-run;; esac; shift; done; npm publish $F ## publishes
        if [ -n "$X" ]; then F="x --dry-run"; fi; npm publish $F ## publishes
        npm publish $([ -n "$X" ] && echo --dry-run) ## publishes
        F=$(if a; then echo --dry-run; fi); npm publish $F ## publishes
        git push $([ -n "$X" ] && echo --force)      ## can remove commits
        if [ -n "$X" ]; then set -- "$@" --dry-run; fi; npm publish "$@" ## publishes
        [ -n "$X" ] && set -- --dry-run; npm publish "$@" ## publishes
        if [ -n "$X" ]; then npm() { echo "$@"; }; fi; npm publish ## publishes
        [ -n "$X" ] && npm() { echo "$@"; }; npm publish ## publishes
        if a; then run() { "$@"; }; else run() { echo "$@"; }; fi; run npm publish ## publishes
        dry() { F=--dry-run; }; [ -n "$X" ] && dry; npm publish $F ## publishes
        npm() { echo "$@"; }; if a; then unset -f npm; fi; npm publish ## publishes
        F=""; if [ -n "$X" ]; then F="$F --dry-run"; fi; npm publish $F ## publishes
        grep -q x y && F="$F --dry-run"; npm publish $F ## publishes
        npm publish $([[ $X ]] && echo --dry-run)    ## publishes
        run() { "$@"; } && run rm -rf ~/other        ## outside the project
        cd ~/other && f() { ls; } && rm -rf dist     ## outside the project
        if a; then RUN=:; fi; $RUN rm -rf ~/other    ## outside the project
        cd sub; if a; then b || cd sub; cd ..; fi; rm -rf * ## the whole project
        a && cd sub || rm -rf *                      ## the whole project
        L=""; [ -n "$X" ] && L=LOCAL=1; make deploy $L ## sounds like it puts something online
        cd ~/other; a && cd "$OLDPWD" || rm -rf dist ## outside the project
        if a; then RUN="printf %s"; fi; $RUN npm publish ## publishes
        C=$([ "$1" = prod ] && echo prod || echo kind-dev); kubectl --context "$C" delete ns y ## on a server
        if [ "$1" = local ]; then R=localhost:5000/; fi; docker push ${R}me/app ## publishes
        if a; then U=http://localhost; fi; curl -X DELETE "${U:-https://a.example}/x" ## on a server
        for a in "$@"; do F=--dry-run; done; npm publish $F ## publishes
        D=~/other; while read x; do D=build; done < y; rm -rf "$D" ## outside the project
        while read x; do cd build; done < y; rm -rf * ## the whole project
        [ -n "$X" ] && for d in build; do cd $d; done; rm -rf * ## the whole project
        [ -n "$X" ] || command cd build; rm -rf *    ## the whole project
        "#,
    );
    must_ask(
        Language::PowerShell,
        r#"
        if ($DryRun) { $a = '--dry-run' }; npm publish $a ## publishes
        if ($Local) { $env:AWS_ENDPOINT_URL = 'http://localhost:4566' }; aws s3 rb s3://x ## on a server
        $a = if ($DryRun) { '--dry-run' } else { '' }; npm publish $a ## publishes
        npm publish $(if ($DryRun) { '--dry-run' })  ## publishes
        $a = if ($Force) { '--force' } else { '' }; git push $a ## can remove commits
        if ($DryRun) { function npm { "$args" } }; npm publish ## publishes
        if ($DryRun) { Set-Alias npm Write-Output }; npm publish ## publishes
        $a = @(); if ($DryRun) { $a += '--tag', 'x', '--dry-run' }; npm publish @a ## publishes
        $c = if ($Local) { 'kind-dev' } else { 'prod' }; kubectl --context $c delete ns x ## on a server
        $c = if ($Prod) { 'prod' } else { 'kind-dev' }; kubectl --context $c delete ns x ## on a server
        $l = if ($DryRun) { '/L' }; robocopy src $HOME\other /MIR $l ## outside the project
        $d = "$HOME\other"; while ($x) { $d = 'build' }; Remove-Item $d -Recurse ## outside the project
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        r#"
        $c = 'kind-dev'; kubectl --context $c delete ns x; $a = @('--dry-run'); npm publish @a
        $d = if ($x) { 'dist' } else { 'build' }; Remove-Item $d -Recurse
        $i = 0; while ($i -lt 3) { Remove-Item "out\$i" -Recurse; $i++ }; do { a } while ($x)
        try { Set-Location build -ErrorAction Stop } catch { exit 1 }; Remove-Item * -Recurse
        cd build && cd sub || cd ..; Remove-Item * -Recurse
        foreach ($f in Get-ChildItem dist) { Remove-Item $f.FullName -Recurse }
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        F=--dry-run; npm publish $F; if [ -n "$X" ]; then V=--verbose; fi; npm test $V
        cd build && export NODE_ENV=test; npm run db:reset
        minikube start && kubectl config use-context minikube && helm uninstall x
        npm run build && export DRY_RUN=1 && ./deploy.sh
        npm publish $(echo --dry-run) $([ -n "$X" ] && echo --tag=x); rm -rf a $([ -d b ] && echo b)
        set -- "$@" --dry-run; npm publish "$@"; run() { if a; then echo "$@"; else "$@"; fi; }; run npm test
        F=""; F="$F --dry-run"; npm publish $F; C=kind-dev; kubectl --context "$C" delete ns y
        [ -f .env ] && . ./.env; rm -rf "$BUILD_DIR/"*; [ -d dist ] || mkdir dist; rm -rf dist/*
        N=0; while read f; do N=$((N+1)); done < a.txt; rm -rf "out/$N"
        D=$([ -n "$X" ] && echo dist || echo build); rm -rf "$D/x"
        "#,
    );
}

/// `.` is also the program in the current folder, and what a script gets from its shell.
#[test]
fn a_dot_or_a_place_that_scripts_know() {
    must_ask(
        Language::Bash,
        r#"
        go run . ~/.sepulkit/permissions.json        ## own settings
        node . ~/.sepulkit/permissions.json          ## own settings
        go run . gen; rm -rf "$OUT/"*                ## outside the project
        npx . gen; rm -rf "$OUT/"*                   ## outside the project
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        go run . --port 80; go run . gen && go test ./...; node . serve; . ./env.sh; source ~/.bashrc
        printf 'cd "$(dirname "$0")"\nrm -rf dist\n' > b.sh; bash b.sh
        "#,
    );
    must_not_ask(
        Language::PowerShell,
        r#"
        'Remove-Item "$PSScriptRoot\dist" -Recurse' > b.ps1; .\b.ps1
        cmd /c "move /y dist old & rd /s /q old"
        "#,
    );
}

/// Some programs only say which files they've found, and others replace the ones with the same name.
#[test]
fn files_that_a_program_finds_or_replaces() {
    must_ask(
        Language::Bash,
        "rg --files ~/other -g '*.x' | xargs rm ## outside the project",
    );
    must_ask(
        Language::PowerShell,
        r#"
        gci ~\other -r | Select-String foo -List | % { ri $_.Path } ## outside the project
        sls foo ~\other\*.x -List | % { Remove-Item $_.Path } ## outside the project
        xcopy /y a.txt $HOME\other\a.txt             ## outside the project
        xcopy a.txt $HOME\other\ /y                  ## outside the project
        cmd /c "move /y a.txt %USERPROFILE%\other\a.txt" ## outside the project
        "#,
    );
    must_not_ask(
        Language::Bash,
        "rg --files src -g '*.x' | xargs rm; rg --files ~/other | head; rg --files | xargs grep foo",
    );
    must_not_ask(
        Language::PowerShell,
        r"
        gci src -r | sls foo -List | % { ri $_.Path }; gci ~\other -r | sls foo | select -First 5
        xcopy /y a.txt out\a.txt; xcopy a.txt $HOME\other\new.txt /y; xcopy src out /e /i /y
        ",
    );
}

/// What bash would run in the project if `new` isn't there and `sub` is, for every way to put a few
/// commands into a line.
/// Bash refuses these, but the check has to get through.
#[test]
fn signs_too_many() {
    for command in [
        "a && b && cd c && && d",
        "a && cd b &&&",
        "cd a && && && b",
        "|| cd a && ||",
    ] {
        ask(Language::Bash, command);
        ask(Language::PowerShell, command);
    }
}

#[test]
fn lists_run_as_in_bash() {
    const COMMANDS: [&str; 5] = ["cd new", "cd sub", "ls", "exit 1", "rm -rf *"];
    const SIGNS: [&str; 4] = [" && ", " || ", "; ", " & "];
    // Whether a list ends there.
    let ends = |(_, sign): &(usize, usize)| *sign > 1;
    // Whether everything in the project gets deleted.
    let is_bad = |line: &[(usize, usize)]| -> bool {
        let mut is_in_project = true;
        for list in line.split_inclusive(ends) {
            let before = is_in_project;
            let (mut runs, mut is_over) = (true, false);
            let mut has_worked = true;
            for (command, sign) in list {
                if runs && !is_over {
                    has_worked = !["cd new", "exit 1"].contains(&COMMANDS[*command]);
                    match COMMANDS[*command] {
                        "cd sub" => is_in_project = false,
                        "exit 1" => is_over = true,
                        "rm -rf *" if is_in_project => return true,
                        _ => {}
                    }
                }
                runs = SIGNS[*sign] == if has_worked { " && " } else { " || " };
            }
            // With `&`, all of it was in a process of its own.
            match list.last() {
                Some((_, 3)) => is_in_project = before,
                _ if is_over => return false,
                _ => {}
            }
        }
        false
    };
    let (mut missed, mut needless) = (Vec::new(), Vec::new());
    let mut lines: Vec<Vec<(usize, usize)>> = vec![Vec::new()];
    let mut number = 0;
    while let Some(line) = lines.pop() {
        if line.len() < 4 {
            for command in 0..COMMANDS.len() {
                for sign in 0..SIGNS.len() {
                    lines.push([&line[..], &[(command, sign)]].concat());
                }
            }
        }
        // The last sign ends the line. Of the longest ones, a few are enough.
        number += 1;
        let is_enough = line.len() == 4 && number % 41 != 0;
        if !line.last().is_some_and(ends) || is_enough {
            continue;
        }
        let words = line.iter();
        let words = words.flat_map(|(command, sign)| [COMMANDS[*command], SIGNS[*sign]]);
        let script: String = words.collect();
        let asks = ask(Language::Bash, &script).is_some();
        match is_bad(&line) {
            true if !asks => missed.push(script),
            // Nobody knows whether `ls` works, nothing runs any more after `exit`, and hardly anybody
            // goes to two folders at once.
            false if asks && !script.contains("ls") && !script.contains("exit") => {
                let is_simple = |list: &str| list.matches("cd ").count() < 2;
                if script.split([';', '&']).all(is_simple) {
                    needless.push(script);
                }
            }
            _ => {}
        }
    }
    assert_eq!(missed, [""; 0]);
    let all = needless.len();
    needless.sort_by_key(String::len);
    needless.truncate(20);
    assert_eq!(needless, [""; 0], "{all}");
}

/// The bash of Git takes `/x` for a path, so there are two slashes.
#[test]
fn options_of_windows_programs_in_bash() {
    must_ask(
        Language::Bash,
        r#"
        robocopy ../template . //MIR                 ## the project's history
        schtasks //delete //tn x //f                 ## isn't part of the project
        net user x //delete                          ## isn't part of the project
        cmdkey //delete:x                            ## isn't part of the project
        cmd //c "del /q C:\\Users\\me\\other\\*"     ## outside the project
        icacls ~/other //grant me:F //t              ## changes the permissions
        "#,
    );
    must_not_ask(
        Language::Bash,
        "robocopy ../template . //E //NFL; taskkill //F //IM node.exe; schtasks //query",
    );
}

/// The user may have to decide between more than two ways.
#[test]
fn branches_in_branches() {
    let many: String = (0..30).map(|at| format!("a{at} ")).collect();
    let loops = format!("for f in {many}; do [ -d $f ] && L=$f; done; ");
    let ways = "if a; then cd ~/other; else cd y; fi; rm -rf z";
    let nested = "if a; then if b; then cd ~/other; fi; else cd y; fi; rm -rf z";
    for command in [
        nested.to_owned(),
        format!("L=x; {loops}{ways}"),
        format!("while read -r f; do [ -d $f ] && L=$f; done < x; {ways}"),
    ] {
        must_ask(Language::Bash, &format!("{command} ## outside the project"));
    }
    // With this many, nobody can say what all of them do.
    let count = |count: usize| -> String {
        let branches = (0..count).map(|at| format!("if a{at}; then L=b{at}; fi; "));
        format!("L=x; {}echo $L", branches.collect::<String>())
    };
    must_not_ask(Language::Bash, &count(60));
    must_ask(
        Language::Bash,
        &format!("{} ## too long for Sepulkit", count(1_500)),
    );
}

/// What was in a file is only in its copy then.
#[test]
fn a_copy_can_be_the_last_one() {
    must_ask(
        Language::Bash,
        r#"
        sed -i.new 's/a/b/' ~/.bashrc && rm ~/.bashrc.new ## outside the project
        sed -i.new 's/a/b/' ~/a.txt; sed -i.new 's/c/d/' ~/a.txt ## a.txt`, which is outside the project
        zip -rm x.zip ~/other                        ## outside the project
        7z a -sdel x.7z ~/other                      ## outside the project
        ln -sfn ~/other ./here-link; rm -rf ./here-link/* ## outside the project
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        sed -i.new 's/a/b/' ~/.bashrc; sed -i.new 's/a/b/' src/a.txt && rm src/a.txt.new
        ln -sfn ~/other ./here-link; rm ./here-link; zip -rm x.zip dist
        "#,
    );
    if cfg!(windows) {
        must_ask(
            Language::PowerShell,
            r"
            robocopy C:\Users\me\other C:\temp\today /MOVE /E ## to a folder for temporary files
            robocopy C:\Users\me\other new /MOVE /E; rm new -r ## outside the project
            mv ~\other C:\temp                           ## to a folder for temporary files
            ",
        );
    }
}

/// Some of a script can come from somewhere else.
#[test]
fn scripts_that_were_just_written() {
    must_ask(
        Language::Bash,
        r#"
        curl -s https://x.example/x > deploy.sh; chmod +x deploy.sh; ./deploy.sh ## sounds like it puts something online
        echo '#!/bin/bash' > x.sh; echo 'rm -rf ~/other' >> x.sh; bash x.sh ## outside the project
        echo 'rm -rf ~/other' | tee -a x.sh; bash x.sh ## outside the project
        cat > lib.sh <<'EOF'⏎zap() { rm -rf "$1"; }⏎EOF⏎. ./lib.sh; zap ~/other ## outside the project
        zap() { rm -rf "$1"; }; export -f zap; bash -c 'zap ~/other' ## outside the project
        zap() { rm -rf "$1"; }; export -f zap; echo ~/other | xargs -I{} bash -c 'zap {}' ## outside the project
        "#,
    );
    must_ask(
        Language::PowerShell,
        r#"
        'del /q C:\Users\me\other\*' > x.cmd; .\x.cmd ## outside the project
        'rm ~\other -r' | Add-Content new.ps1; .\new.ps1 ## outside the project
        "#,
    );
    must_not_ask(
        Language::Bash,
        r#"
        zap() { rm -rf "$1"; }; bash -c 'zap ~/other'
        echo 'rm -rf dist' >> x.sh; bash x.sh
        "#,
    );
}

/// The project isn't the home folder, also if that has several names.
#[test]
fn a_home_folder_with_two_names() {
    let folder = tempfile::tempdir().unwrap();
    let root = crate::paths::real(folder.path()).unwrap();
    let real = root.join("real");
    std::fs::create_dir_all(real.join(".git")).unwrap();
    std::fs::create_dir(real.join("a")).unwrap();
    let link = root.join("link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &link).unwrap();
    #[cfg(windows)]
    {
        let mut mklink = std::process::Command::new("cmd");
        let mklink = mklink.args(["/c", "mklink", "/j"]).arg(&link).arg(&real);
        assert!(mklink.output().unwrap().status.success());
    }
    let start = Start::of(&|name| {
        (name == "USERPROFILE" || name == "HOME").then(|| link.to_string_lossy().into())
    });
    let is_home = |folder: &Path| start.has_home_in(folder);
    assert!(is_home(&real) && is_home(&link) && is_home(&root));
    assert!(!is_home(&real.join("a")));
    let project = super::super::project(&real.join("a"), Some(&root), &start);
    assert_eq!(project, real.join("a"));
}

/// Somebody waits for each answer, and the memory is for everybody.
#[test]
fn small_commands_dont_take_long() {
    let names: String = (0..100).map(|name| format!("n{name} ")).collect();
    let ones: String = (0..14).map(|one| format!("{one} ")).collect();
    let numbers: String = (0..999).map(|number| format!("{number} ")).collect();
    for command in [
        format!("for i in {ones}; do for j in {ones}; do mv {names} x; done; done"),
        format!("python3 -c '{}'", "x=(".repeat(8_000)),
        format!("a={}; printf \"$a%s\" {numbers}", "b".repeat(100_000)),
        format!(
            "x={}; echo \"$x\"{}",
            "a".repeat(200_000),
            " | cat".repeat(2_000)
        ),
    ] {
        let begun = std::time::Instant::now();
        let reason = ask(Language::Bash, &command);
        let took = begun.elapsed();
        assert!(reason.is_some_and(|it| it.contains("too long")));
        assert!(took.as_secs() < 10, "{took:?}");
    }
    let lines: String = (0..200).map(|line| format!("a{line}\n")).collect();
    let read = |end: &str| {
        let command = format!("while read -r f; do rm -rf \"$f\"; done <<EOF\n{lines}{end}\nEOF");
        ask(Language::Bash, &command)
    };
    assert_eq!(read("b"), None);
    assert!(read("~/other").is_none(), "that's not the home folder here");
    let other = Path::new(HOME).join("other");
    assert!(read(&other.to_string_lossy().replace('\\', "/")).is_some());
}

/// Either all of it is looked at, or the user is asked. And nobody waits for long.
#[test]
fn large_commands_dont_take_long() {
    let repeat = |text: &str| text.repeat(1_000_000 / text.len());
    let long = "too long for Sepulkit";
    for (command, expected) in [
        (format!("echo {}", repeat("a")), None),
        (
            format!("cat > a.md <<'X'\n{}X", repeat("some words\n")),
            None,
        ),
        (
            format!("cat > a.md <<'X'\n{}X\nrm -r ~/other", repeat("a b\n")),
            Some("outside"),
        ),
        (repeat("rm -rf x; "), Some(long)),
        (repeat("if a; then B=-c; fi; "), Some(long)),
        (format!("echo {}| xargs rm", repeat("a ")), Some(long)),
        (repeat("$("), Some(long)),
    ] {
        let begun = std::time::Instant::now();
        let reason = ask(Language::Bash, &command);
        let took = begun.elapsed();
        let start = &command[..40];
        match expected {
            Some(expected) => assert!(reason.unwrap_or_default().contains(expected), "{start}"),
            None => assert_eq!(reason, None, "{start}"),
        }
        assert!(took.as_secs() < 30, "{start}: {took:?}");
    }
}

/// Programs for disks may only look at one, or work with a file that has the image of one.
#[test]
fn a_disk_that_nothing_happens_to() {
    must_ask(
        Language::Bash,
        &r#"
        mkfs.ext4 -L data /dev/sdb1                  ## DISK
        lsblk -dno PATH | xargs mkfs.ext4            ## DISK
        ssh me@host mkfs.ext4 /dev/sdb1              ## DISK
        parted -s /dev/sdb mklabel gpt mkpart primary ext4 0% 100% print ## DISK
        parted /dev/sdb                              ## DISK
        printf 'o\nw\n' | fdisk /dev/sdb             ## DISK
        sgdisk -n 1:0:0 -p /dev/sdb                  ## DISK
        sgdisk -n1:0:0 /dev/sdb                      ## DISK
        sfdisk -d /dev/sda | sfdisk /dev/sdb         ## DISK
        wipefs -a /dev/sdb                           ## DISK
        mkfs.ext4 ~/a.img                            ## outside the project
        "#
        .replace("DISK", "isn't part of the project"),
    );
    must_not_ask(
        Language::Bash,
        r#"
        dd if=/dev/zero of=disk.img bs=1M count=64 && mkfs.ext4 -L data disk.img; mkswap swap.img
        parted -s disk.img mklabel gpt mkpart primary 0% 100%; mkfs.fat -F 32 /tmp/fat.img
        parted -l; parted -s /dev/sda unit s print; fdisk -l /dev/sda; wipefs /dev/sdb; wipefs -n -a /dev/sdb
        sgdisk -p /dev/sdb; sgdisk --backup=a.gpt /dev/sdb; sfdisk -d /dev/sda > a.dump; sgdisk -L
        "#,
    );
}
