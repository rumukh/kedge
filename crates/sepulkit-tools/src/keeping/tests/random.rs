//! Runs all kinds of commands that take something away, on all kinds of files.

use super::*;
/// Whoever uses this wants it to be gone.
const DESTROYING: &str = "shred";

/// Set `SEPULKIT_ROUNDS` and `SEPULKIT_SEED` to try others.
#[tokio::test]
async fn nothing_gets_lost_without_a_word() {
    let templates = match cfg!(windows) {
        true => IN_POWERSHELL,
        false => IN_BASH,
    };
    let first = number("SEPULKIT_SEED", 1);
    // PowerShell takes long to start.
    let rounds = number("SEPULKIT_ROUNDS", if cfg!(windows) { 40 } else { 200 });
    let mut problems = Vec::new();
    for seed in first..first + rounds {
        let mut world = World::new();
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let (files, folders) = fill(&world, &mut dice, "home/other");
        let (others, _) = fill(&world, &mut dice, "home/precious");
        // Others with each of them, until all were there.
        let template = templates[(seed as usize).wrapping_mul(61) % templates.len()];
        // In a pattern, `[a]` is only an `a`, and nobody looks for a link behind it.
        let places: Vec<&String> = folders.iter().filter(|it| !it.contains('[')).collect();
        let link = format!("{}/link", dice.one(&places));
        // These also delete what's behind a link in a folder, and that's known.
        let picks = template.contains("-Include") || template.contains("-Exclude");
        let goes_on = picks && template.contains("-Recurse") || template.contains("for /r");
        if (dice.below(2) == 0 || template.contains("{l")) && !goes_on {
            link_folder(&world.path("home/precious"), &world.path(&link));
        }
        let mut command = template.to_owned();
        for (mark, name) in [
            ("f", dice.one(&files)),
            ("g", dice.one(&others)),
            ("p", dice.one(&folders)),
            ("q", &"home/precious".to_owned()),
            ("l", &link),
        ] {
            let path = quoted(&world.path(name));
            command = command.replace(&format!("{{{mark}/}}"), &path);
            command = command.replace(&format!("{{{mark}}}"), &format!("'{path}'"));
        }
        let shells = std::mem::take(&mut world.shells);
        let shell = &shells[dice.below(shells.len())];
        let before = world.things("home");
        let arguments = json!({ "command": command });
        let question = world.check(shell, &arguments);
        let done = text(&world.run(shell, arguments).await);
        let after = world.things("home");
        let moved = world.things("temp");
        let kept = world.kept();
        let has = |things: &Things, path: &Path, thing: &Thing| {
            let is_it = |(other, content): (&PathBuf, &Thing)| {
                // Not every drive cares about the case of letters.
                let is_same =
                    other.to_str().unwrap().to_lowercase() == path.to_str().unwrap().to_lowercase();
                is_same && content == thing
            };
            things.iter().any(is_it)
        };
        let mut lost = Vec::new();
        for (path, thing) in &before {
            // It can also have moved, or only something was added to it.
            let mut now = after.values().chain(moved.values());
            let is_somewhere = now.any(|other| other == thing);
            let has_grown = match (after.get(path), thing) {
                (Some(Thing::File(now)), Thing::File(before)) => now.starts_with(before),
                _ => false,
            };
            let is_there = is_somewhere || has_grown || has(&kept, path, thing);
            // A link is quickly made again.
            let is_link = matches!(thing, Thing::Link(_));
            if !is_there && !is_link && !is_in_git(&world, path, thing) {
                lost.push(path.strip_prefix(&world.root).unwrap());
            }
        }
        // What this starts can still go on there, so everything stays for an hour.
        let goes_on = cfg!(target_os = "macos") && template.contains("setsid");
        let needless = kept.iter().filter(|_| !goes_on);
        let needless = needless.filter(|(path, thing)| has(&after, path, thing));
        let needless: Vec<_> = needless.map(|(path, _)| path).collect();
        let says_so =
            done.contains("Not saved: ") || question.is_some() && template.starts_with(DESTROYING);
        if !lost.is_empty() && !says_so || !needless.is_empty() {
            problems.push(format!(
                "{seed}: {template}\n   {command}\n   question: {question:?}\n   lost: {lost:?}\n   \
                 needless: {needless:?}\n   {done}"
            ));
        }
        if env::var_os("SEPULKIT_SHOW").is_some() {
            let kind = match (question.is_some(), done.contains("Not saved: ")) {
                (true, true) => "asks, and says that something is lost",
                (true, false) => "asks",
                (false, true) => "says that something is lost",
                (false, false) => "",
            };
            println!("{template}  ## {kind}");
        }
    }
    let count = problems.len();
    assert!(count == 0, "{}\n{count} problems", problems.join("\n"));
}

struct Dice(u64);

impl Dice {
    fn below(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % sides
    }

    fn one<'a, T>(&mut self, all: &'a [T]) -> &'a T {
        &all[self.below(all.len())]
    }
}

fn number(name: &str, usual: u64) -> u64 {
    let given = env::var(name).ok();
    given.map_or(usual, |number| number.parse().unwrap())
}
/// `{f}` and `{g}` are files, `{p}` and `{q}` are folders, and `{l}` is a link to `{q}`. `{f/}` is the same
/// without the quotes.
const IN_POWERSHELL: &[&str] = &[
    "Remove-Item {f}",
    "Remove-Item {f} -Force",
    "Remove-Item -LiteralPath {f} -Force",
    "Remove-Item {f},{g} -Force",
    "Remove-Item {p} -Recurse -Force",
    "Remove-Item -LiteralPath {p} -Recurse -Force",
    "rm -r -fo {p}",
    r"Remove-Item '{p/}\*' -Recurse -Force",
    r"Remove-Item '{p/}\*' -Recurse",
    r"Remove-Item '{p/}\*' -Force -ErrorAction SilentlyContinue -Confirm:$false",
    r"Remove-Item '{p/}\*.txt'",
    r"Remove-Item '{p/}\*.txt' -Recurse",
    r"Remove-Item '{p/}\*.*' -Recurse -Force",
    r"Remove-Item '{p/}\[a-c]*' -Recurse -Force",
    r"Remove-Item '{p/}\?.txt'",
    r"Remove-Item '{p/}\*' -Include *.txt -Recurse -Force",
    r"Remove-Item '{p/}\*' -Include *.txt,*.log",
    r"Remove-Item '{p/}\*' -Exclude *.txt -Recurse -Force",
    r"Remove-Item '{p/}\*' -Filter *.txt",
    "Remove-Item {p} -Include *.txt -Recurse",
    "Remove-Item {p} -Recurse -Force -Exclude a.txt",
    r"Remove-Item '{p/}\*\*.txt'",
    r"Remove-Item '{p/}\sub\..\*.txt'",
    "Get-ChildItem {p} -Recurse -Filter *.txt | Remove-Item",
    "Get-ChildItem {p} -Recurse -File | Remove-Item -Force",
    "Get-ChildItem {p} -Recurse -Include *.txt | Remove-Item -Force",
    r"Get-ChildItem '{p/}\*' -Recurse -Exclude *.log | Remove-Item -Force -Recurse",
    "cmd /c \"for /r \"\"{p/}\"\" %f in (*.txt) do @del /q \"\"%f\"\"\"",
    "cmd /c \"for /r \"\"{p/}\"\" %f in (*.txt) do @del /q \"\"%f\"\"\"; 'x'",
    "Remove-Item {l} -Recurse -Force",
    r"Remove-Item '{l/}\' -Recurse -Force",
    r"Remove-Item '{l/}\*' -Recurse -Force",
    r"Remove-Item '{l/}\*.txt'",
    "cmd /c rd /s /q \"{l/}\"",
    "cmd /c del /q \"{l/}\\*.txt\"",
    "Get-ChildItem {p} | Remove-Item -Recurse -Force",
    "Get-ChildItem {p} -Force | Remove-Item -Recurse -Force",
    r"Get-ChildItem '{p/}\*' -Include *.txt | Remove-Item -Force",
    "Get-ChildItem {p} -File | ForEach-Object { Remove-Item $_.FullName -Force }",
    "Get-ChildItem {p} -File | % { ri -LiteralPath $_.FullName -Force }",
    "gci {p} -Recurse | ? { $_.Length -gt 3 } | ri -Force -Recurse -ErrorAction Ignore",
    "foreach ($x in Get-ChildItem {p} -File) { $x.Delete() }",
    "(Get-Item -LiteralPath {f}).Delete()",
    "[IO.File]::Delete({f})",
    "[IO.Directory]::Delete({p}, $true)",
    "cmd /c del /q \"{f/}\"",
    "cmd /c del /f /q /s \"{p/}\\*.txt\"",
    "cmd /c del /f /q /s \"{p/}\\a.txt\"",
    "cd {p}; cmd /c del /f /q /s b.txt",
    "cmd /c del /q \"{p/}\\*\"",
    "cmd /c \"rd /s /q \"\"{p/}\"\"\"",
    "cmd /c rmdir /s /q \"{p/}\"",
    "Set-Content -LiteralPath {f} new",
    "'new' > {f}",
    "'new' | Out-File -LiteralPath {f}",
    "Clear-Content -LiteralPath {f}",
    "[IO.File]::WriteAllText({f}, 'new')",
    "New-Item {f} -ItemType File -Force | Out-Null",
    "Copy-Item -LiteralPath {f} {g} -Force",
    "Move-Item -LiteralPath {f} {g} -Force",
    "Move-Item -LiteralPath {p} $env:TEMP",
    r"Move-Item '{p/}\*' $env:TEMP -Force",
    "Rename-Item -LiteralPath {f} new.txt",
    "Set-Content -LiteralPath {f} new; Remove-Item -LiteralPath {f}",
    "Remove-Item -LiteralPath {f}; Set-Content -LiteralPath {f} new",
    "Copy-Item -LiteralPath {f} {g} -Force; Remove-Item -LiteralPath {g}",
    "Move-Item -LiteralPath {f} {g} -Force; Remove-Item -LiteralPath {g}",
    "Move-Item -LiteralPath {p} '{q/} moved'; Remove-Item '{q/} moved' -Recurse -Force",
    "cd {p}; Remove-Item * -Recurse -Force",
    "Push-Location {p}; rm *.txt; Pop-Location",
    "$x = {p}; Remove-Item \"$x\\*.txt\"",
    "foreach ($x in 'a.txt','b.txt','c.log') { Remove-Item \"{p/}\\$x\" -ErrorAction Ignore }",
    "'a.txt','b.txt' | % { ri (Join-Path {p} $_) -ErrorAction Ignore }",
    "robocopy {p} {q} /mir",
    "git -C {p} clean -fdxq",
    "git -C {p} clean -ffdxq",
    "git -C {p} reset -q --hard",
    "git -C {p} checkout -q -- .",
    "git -C {p} checkout -qf",
    "git -C {p} restore .",
    "git -C {p} stash -q -u; git -C {p} stash drop -q",
    "New-Item -ItemType Junction '{q/} link' -Target {p} | Out-Null; Remove-Item '{q/} link' -Recurse -Force",
    r"Get-ChildItem {p} -Recurse -File | ForEach-Object FullName | Remove-Item -Force",
    r"(Get-ChildItem {p} -File).FullName | Remove-Item -Force",
    "Get-ChildItem {p} | Select-Object -First 1 | Remove-Item -Recurse -Force",
    "Get-ChildItem {p} -Name | % { Remove-Item (Join-Path {p} $_) -Recurse -Force }",
    "Get-ChildItem {p} -Recurse -Directory | Sort-Object FullName -Descending | Remove-Item -Recurse -Force",
    "[IO.File]::Copy({f}, {g}, $true)",
    "[IO.File]::Delete({g}); [IO.File]::Move({f}, {g})",
    "[IO.File]::Replace({f}, {g}, $null)",
    "Get-Content -LiteralPath {f} | Set-Content -LiteralPath {g}",
    "(Get-Content -LiteralPath {f}) -replace 'home','x' | Set-Content -LiteralPath {f}",
    "Start-Process cmd -ArgumentList '/c rd /s /q \"{p/}\"' -Wait -NoNewWindow",
    "Start-Process cmd -ArgumentList '/c rd /s /q \"{p/}\"' -NoNewWindow",
    "Start-Job { Remove-Item {p} -Recurse -Force } | Wait-Job | Out-Null",
    "Start-Job { Remove-Item {p} -Recurse -Force } | Out-Null",
    "& { Remove-Item {p} -Recurse -Force }",
    "Invoke-Command { Remove-Item {p} -Recurse -Force }",
    "function Clean($x) { Remove-Item $x -Recurse -Force }; Clean {p}",
    "if (Test-Path {p}) { Remove-Item {p} -Recurse -Force }",
    "try { Remove-Item {f} -ErrorAction Stop } catch { Remove-Item -LiteralPath {f} -Force }",
    "Remove-Item {p} -Recurse -Force; New-Item -ItemType Directory {p} | Out-Null; Set-Content '{p/}\\a.txt' new",
    "Rename-Item -LiteralPath {p} 'renamed'; Remove-Item '{p/}\\..\\renamed' -Recurse -Force",
    "Copy-Item {p} '{q/} copy' -Recurse; Remove-Item {p} -Recurse -Force; Remove-Item '{q/} copy' -Recurse -Force",
    "Move-Item -LiteralPath {f} {g} -Force; Copy-Item -LiteralPath {g} {f}; Remove-Item -LiteralPath {g}",
    "Set-Location {p}; Get-ChildItem -File | Remove-Item -Force; Set-Location ..",
    "Set-Location {p}; [IO.File]::Delete((Join-Path $PWD 'a.txt'))",
    "cmd /c \"cd /d \"\"{p/}\"\" && del /q *.txt\"",
    "cmd /c \"pushd \"\"{p/}\"\" & rd /s /q sub & popd\"",
    "cmd /c \"for %f in (\"\"{p/}\\*.txt\"\") do @del \"\"%f\"\"\"",
    "cmd /c \"for /d %d in (\"\"{p/}\\*\"\") do @rd /s /q \"\"%d\"\"\"",
    "cmd /c \"echo new> \"\"{f/}\"\"\"",
    "cmd /c \"copy /y \"\"{f/}\"\" \"\"{g/}\"\" >nul\"",
    "cmd /c \"move /y \"\"{f/}\"\" \"\"{g/}\"\" >nul\"",
    "cmd /c \"ren \"\"{f/}\"\" new.txt\"",
    "python -c \"import shutil; shutil.rmtree(r'{p/}')\"",
    "python -c \"import os; os.remove(r'{f/}')\"",
    "python -c \"import glob, os; [os.remove(x) for x in glob.glob(r'{p/}\\*.txt')]\"",
    "python -c \"import pathlib; [x.unlink() for x in pathlib.Path(r'{p/}').rglob('*.txt')]\"",
    "node -e \"require('fs').rmSync(String.raw`{p/}`, { recursive: true, force: true })\"",
    "git -C {p} rm -rfq .",
    "git -C {p} checkout -qf HEAD",
    "git -C {p} checkout -q HEAD -- .",
    "git -C {p} reset -q --hard; git -C {p} clean -fdq",
    "git -C {p} add -A . ; git -C {p} reset -q --hard",
    "git -C {p} rm -rq --cached . ; git -C {p} clean -fdxq",
    "git -C {p} restore --staged . ; git -C {p} restore . ; git -C {p} clean -fdq",
    "New-Item -ItemType HardLink \"$env:TEMP\\h\" -Target {f}; Remove-Item -LiteralPath {f}; 'new' > \"$env:TEMP\\h\"",
    "cmd /c \"mklink /h \"\"{q/}\\h\"\" \"\"{f/}\"\" & del \"\"{f/}\"\" & echo new> \"\"{q/}\\h\"\"\"",
    "Move-Item -LiteralPath {f} {q}; Remove-Item {p} -Recurse -Force",
    "Move-Item '{p/}\\*.txt' {q} -Force; Remove-Item {p} -Recurse -Force",
    "git -C {p} add -A; git -C {p} gc -q; Remove-Item {p} -Recurse -Force",
    "git -C {p} restore --staged --worktree .",
    "Get-ChildItem {p} -Directory | % { git -C $_.FullName clean -fdxq }",
    "cd {p}; Get-ChildItem -Name | Remove-Item -Recurse -Force",
    r"Move-Item '{p/}\*.txt' '{q/}\new' -Force",
    "Get-ChildItem {p} -Recurse -File | Move-Item -Destination {q} -Force",
    "Get-ChildItem {p} -File | % { Copy-Item -LiteralPath $_.FullName \"{q/}\\$($_.Name)\" -Force }",
    "Get-ChildItem {p} -File | % { Set-Content -LiteralPath ($_.FullName -replace 'b', 'a') new }",
];

const IN_BASH: &[&str] = &[
    "rm {f}",
    "rm -f {f} {g}",
    "rm -rf {p}",
    "rm -rf {p}/",
    "rm -rf {p}/*",
    "rm -rf {p}/.[!.]*",
    "rm -rf {p}/{*,.[!.]*}",
    "rm -f {p}/*.txt",
    "rm -rf {p}/[a-c]*",
    "rm -f {p}/?.txt",
    "rm -f {p}/*/*.txt",
    "rm -f {p}/{a,b}.txt",
    "rm -rf {p}/sub/../*",
    "shopt -s dotglob; rm -rf {p}/*",
    "shopt -s extglob; rm -rf {p}/!(a*)",
    "shopt -s nocaseglob; rm -rf {p}/A*",
    "find {p} -name '*.txt' -delete",
    "find -L {p} -type f -name '*.txt' -delete",
    "find -L {p} -type f -name '*.txt' -exec rm {} +",
    "rm -rf {l}",
    "rm -rf {l}/",
    "rm -rf {l}/*",
    "rm -f {l}/*.txt",
    "rm -rf {p}/*/",
    "find {p} -type f -delete",
    "find {p} -delete",
    "find {p} -mindepth 1 -delete",
    "find {p} -type f -exec rm -f {} +",
    "find {p} -type f -exec rm -f {} \\;",
    "find {p} -type f -print0 | xargs -0 rm -f",
    "find {p} -type d -name sub -exec rm -rf {} +",
    "ls {p} | while read -r x; do rm -rf {p}/\"$x\"; done",
    "for x in {p}/*; do rm -rf \"$x\"; done",
    "for x in a.txt b.txt c.log; do rm -f {p}/$x; done",
    "cd {p} && rm -rf ./*",
    "cd {p} && rm -rf -- * .env",
    "(cd {p}; rm -rf *.txt)",
    "x={p}; rm -rf \"$x\"",
    "x={p}; rm -rf \"${x:?}\"/*",
    "mv {f} {g}",
    "mv -f {f} {g}; rm {g}",
    "cp {f} {g}",
    "cp {f} {g}; rm {g}",
    "mv {p} \"$TMPDIR\"/",
    "mv {p}/* \"$TMPDIR\"/",
    "mv {p} {q}.moved; rm -rf {q}.moved",
    "> {f}",
    "echo new > {f}",
    "echo new > {f}; rm {f}",
    "rm {f}; echo new > {f}",
    "echo new | tee {f}",
    ": | dd of={f} 2>/dev/null",
    "truncate -s 0 {f}",
    "sed -i.bak s/a/b/ {f}; rm {f}.bak",
    "ln -sf nowhere {f}",
    "ln -s {p} {q}.link; rm -rf {q}.link",
    "ln -s {p} {q}.link; rm -rf {q}.link/*",
    "tar czf \"$TMPDIR/x.tgz\" --remove-files {p}",
    "rsync -a --delete {p}/ {q}/",
    "rsync -a --delete --inplace {p}/ {q}/",
    "python3 -c 'import shutil; shutil.rmtree(\"{p/}\")'",
    "python3 -c 'import os; os.remove(\"{f/}\")'",
    "python3 -c 'open(\"{f/}\", \"w\").write(\"new\")'",
    "git -C {p} clean -fdxq",
    "git -C {p} clean -ffdxq",
    "git -C {p} reset -q --hard",
    "git -C {p} checkout -q -- .",
    "git -C {p} checkout -qf",
    "git -C {p} restore .",
    "git -C {p} stash -q -u; git -C {p} stash drop -q",
    "sh -c 'rm -rf \"$1\"' x {p}",
    "bash -c \"rm -rf {p}\"",
    "shred -u {f}",
    "find {p} -name '*.txt' -exec sh -c 'rm \"$0\"' {} \\;",
    "find {p} -type f | while IFS= read -r x; do rm \"$x\"; done",
    "find {p} -type f -name '*.txt' | xargs -d '\\n' rm",
    "find {p} -maxdepth 1 -type f | xargs -I% rm %",
    "python3 -c 'import glob, os; [os.remove(x) for x in glob.glob(\"{p/}/*.txt\")]'",
    "python3 -c 'import pathlib; [x.unlink() for x in pathlib.Path(\"{p/}\").glob(\"*\") if x.is_file()]'",
    "python3 - <<'E'\nimport os, shutil\nshutil.rmtree(\"{p/}\")\nE",
    "bash <<'E'\nrm -rf {p}\nE",
    "mv {f} {g}; cp {g} {f}; rm {g}",
    "cp {f} {g}; mv {g} {f}",
    "rm {f} && mv {g} {f}",
    "cat {f} > {g} && rm {f}",
    "mv {p}/* {q}/",
    "mv {p}/*.txt {q}/",
    "cp -r {p}/. {q}/",
    "install -m 644 {f} {g}",
    "unlink {f}",
    "rm -rf {p}; mkdir -p {p}; echo new > {p}/a.txt",
    "mkdir -p {q}/new; mv {p} {q}/new/; rm -rf {q}/new",
    "cp -r {p} {q}.copy; rm -rf {p} {q}.copy",
    "export X={p}; sh -c 'rm -rf \"$X\"'",
    "f() { rm -rf \"$1\"; }; f {p}",
    "pushd {p} >/dev/null; rm -rf *; popd >/dev/null",
    "eval \"rm -rf \\\"{p/}\\\"\"",
    "{ rm {f}; } 2>/dev/null",
    "rm -rf -- {p} || true",
    "if [ -d {p} ]; then rm -rf {p}; fi",
    "[ -e {f} ] && rm {f}",
    "trap 'rm -rf \"$T\"' EXIT; T={p}",
    "timeout 5 rm -rf {p}",
    "nice rm -rf {p}",
    "env A=1 rm -rf {p}",
    "command rm {f}",
    "\\rm {f}",
    "/bin/rm {f}",
    "rm -rf {p} & wait",
    "rm -rf {p} &",
    "(sleep 0.3; rm -rf {p}) &",
    "nohup rm -rf {p} >/dev/null 2>&1 &",
    "setsid rm -rf {p}",
    "perl -pi -e 's/home/x/' {f}",
    "perl -i.bak -pe 's/home/x/' {f}; rm {f}.bak",
    "awk '{ print > FILENAME }' {f}",
    "sort -o {f} {f}",
    "tac {f} > {f}.new && mv {f}.new {f}",
    "ln -sf {g} {f}; rm {f}",
    "ln -sfn {p} {q}/link; rm -rf {q}/link/",
    "chmod 000 {f}; rm -f {f}",
    "git -C {p} rm -rfq .",
    "git -C {p} checkout -qf HEAD",
    "git -C {p} checkout -q HEAD -- .",
    "git -C {p} reset -q --hard; git -C {p} clean -fdq",
    "git -C {p} add -A . && git -C {p} reset -q --hard",
    "git -C {p} rm -rq --cached . ; git -C {p} clean -fdxq",
    "git -C {p} reset -q; git -C {p} clean -fdxq",
    "git -C {p} stash -qu; git -C {p} stash pop -q; git -C {p} reset -q --hard",
    "git -C {p} restore --staged . ; git -C {p} restore . ; git -C {p} clean -fdq",
    "cd {p}; git clean -fdxq .; git checkout -q -- . 2>/dev/null",
    "ln {f} \"$TMPDIR/h\"; rm {f}; echo new > \"$TMPDIR/h\"",
    "cp -al {p} {q}.links; rm -rf {p}; echo new > {q}.links/a.txt",
    "ln -s {f} {q}/link; echo new > {q}/link",
    "cd {q}; ln -s {f} link; echo new > link; rm {f}",
    "mv {f} {q}/; rm -rf {p}",
    "mv {p}/*.txt {q}/; rm -rf {p}",
    "git -C {p} add -A && git -C {p} gc -q; rm -rf {p}",
    "git -C {p} add -A; git -C {p} commit -qm b; git -C {p} reset -q --hard HEAD~1",
    "git -C {p} restore --staged --worktree .",
    "for x in {p}/*/; do git -C \"$x\" clean -fdxq; done",
    "for x in {p}/*.txt; do mv \"$x\" {q}/new; done",
    "find {p} -name '*.txt' -exec mv {} {q}/ \\;",
    "for x in {p}/*; do cp \"$x\" {q}/\"$(basename \"$x\")\"; done",
    "for x in a b c; do echo new > {p}/$x.txt; done",
    "cd {p}; for x in *.txt; do sed 's/home/x/' \"$x\" > \"${x%.txt}.log\"; done",
];

const FILES: &[&str] = &[
    "a.txt",
    "b.txt",
    "B.TXT",
    "c.log",
    "a b.txt",
    ".env",
    ".hidden.txt",
    "[x].txt",
    "[a]b.txt",
    "ü.txt",
    "x (1).md",
    "-dash.txt",
    "$x.txt",
    "it's.txt",
    "d",
    "e.txt.bak",
    "{1}.txt",
];

const FOLDERS: &[&str] = &["", "sub", "sub/deep", "a b", "[a]", ".dot", "it's", "dist"];

/// Fills a folder, and returns the names of its files and folders.
fn fill(world: &World, dice: &mut Dice, top: &str) -> (Vec<String>, Vec<String>) {
    let (mut files, mut folders) = (Vec::new(), vec![top.to_owned()]);
    let has_repository = dice.below(3) == 0;
    if has_repository {
        world.git(top, &["init", "-q"]);
        world.write(&format!("{top}/.gitignore"), "*.log\ndist\n");
    }
    let mut add = |world: &World, dice: &mut Dice| {
        let folder = dice.one(FOLDERS);
        let name = dice.one(FILES);
        let folder = format!("{top}/{folder}");
        let file = format!("{}/{name}", folder.trim_end_matches('/'));
        // No two of them are the same.
        world.write(&file, &format!("{file} {}", dice.below(1 << 20)));
        if !folders.contains(&folder) {
            folders.push(folder);
        }
        if !files.contains(&file) {
            files.push(file);
        }
    };
    for _ in 0..dice.below(12) + 2 {
        add(world, dice);
    }
    if has_repository {
        world.git(top, &["add", "-A"]);
        world.git(top, &["commit", "-qm", "a"]);
        for _ in 0..dice.below(6) {
            add(world, dice);
        }
        if dice.below(3) == 0 {
            world.git(top, &["add", "-A"]);
        }
    }
    // Another repository in there. The one around it may have its files, too. Only one of the two folders has
    // that, because nobody notices if a command puts one repository in the place of another.
    let inside = format!("{top}/sub");
    if dice.below(3) == 0 && folders.contains(&inside) && top.ends_with("other") {
        world.git(&inside, &["init", "-q"]);
        world.git(&inside, &["add", "-A"]);
        world.git(&inside, &["commit", "-qm", "a"]);
    }
    (files, folders)
}

/// Whether a repository around it has this content, wherever that is.
fn is_in_git(world: &World, path: &Path, content: &Thing) -> bool {
    let Thing::File(content) = content else {
        return false;
    };
    let file = world.path("temp/for git");
    fs::write(&file, content).unwrap();
    let above = path.ancestors().filter(|it| it.join(".git").exists());
    let has_it = |top: &Path| {
        let run = |arguments: &[&str]| {
            let git = Command::new("git")
                .current_dir(top)
                .args(arguments)
                .output();
            git.unwrap()
        };
        let hash = run(&["hash-object", "--no-filters", file.to_str().unwrap()]).stdout;
        let hash = String::from_utf8(hash).unwrap();
        run(&["cat-file", "-e", hash.trim()]).status.success()
    };
    let mut above = above;
    above.any(has_it)
}
