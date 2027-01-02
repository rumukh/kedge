//! What a command takes away.

use sepulkit_saved::How;

use super::*;
use crate::irreversible::takes;

/// `-` is for what's deleted, `>` for what gets another content, `~` for what only moves, and a word for a
/// checkout in which git does that. `[a*]` are
/// names in a folder, `[*/a*]` those anywhere in there, `(…)` is only a guess, and `?` is something that nobody
/// knows.
fn lost(language: Language, command: &str) -> String {
    let taken = with_situation(&everything_exists, language, |it| takes(command, it));
    let home = HOME.replace('\\', "/");
    let losses = taken.losses.iter().map(|loss| {
        let how = match loss.how {
            How::Deletes => "-",
            How::Replaces => ">",
            How::Moves => "~",
            How::Switches => "switch ",
            How::Resets => "reset ",
            How::Cleans => "clean ",
        };
        let path = loss.path.to_str().unwrap().replace('\\', "/");
        let path = path.replace(&home, "~").replace("~/project/", "");
        let names = loss.names.as_ref().map(|names| {
            let deep = if names.is_deep { "*/" } else { "" };
            let last = names.last.as_ref();
            let last = last.map(|it| format!("/{}", it.text()));
            format!(
                "[{deep}{}{}]",
                names.pattern.text(),
                last.unwrap_or_default()
            )
        });
        let text = format!("{how}{path}{}", names.unwrap_or_default());
        if loss.is_guess {
            format!("({text})")
        } else {
            text
        }
    });
    let more = taken.is_vague.then(|| "?".into());
    losses.chain(more).collect::<Vec<_>>().join(" ")
}

/// Nobody can delete what a server of a build tool has open there, whether somebody would miss it or not.
#[cfg(windows)]
#[test]
fn it_is_known_what_has_to_be_free() {
    let cleared = |language, command: &str| {
        let taken = with_situation(&everything_exists, language, |it| takes(command, it));
        let project = format!("{}/project", HOME.replace('\\', "/"));
        let places = taken
            .cleared
            .iter()
            .map(|it| it.to_str().unwrap().replace('\\', "/"));
        let places = places.map(|it| {
            it.replace(&format!("{project}/"), "")
                .replace(&project, ".")
        });
        places.collect::<Vec<_>>().join(" ")
    };
    for (command, expected) in [
        ("rm -rf bin node_modules", "bin node_modules"),
        ("git worktree remove ../fix", "../fix"),
        ("git clean -fdx; git switch main", "."),
        ("mv a b; echo a > b; git reset --hard", ""),
    ] {
        let found = cleared(Language::Bash, command);
        let found = found.replace(&format!("{}/fix", HOME.replace('\\', "/")), "../fix");
        assert_eq!(found, expected, "{command}");
    }
    assert_eq!(
        cleared(Language::PowerShell, "Remove-Item obj -Recurse"),
        "obj"
    );
}

#[track_caller]
fn check(language: Language, cases: &[(&str, &str)]) {
    let wrong = cases.iter().filter_map(|(command, expected)| {
        let lost = lost(language, command);
        (lost != *expected).then(|| format!("{command}\n    {lost}\n"))
    });
    let wrong: String = wrong.collect();
    assert!(wrong.is_empty(), "{language:?}:\n{wrong}");
}

#[test]
fn a_command_says_what_it_takes_away() {
    check(
        Language::Bash,
        &[
            ("rm a.txt ~/other/b.txt", "-~/other/b.txt -a.txt"),
            // It saves the file itself.
            ("sepulkit changes --undo a.txt --undo=b.txt", ""),
            ("rm -rf build ~/other/*.log", "-~/other[*.log] -build"),
            ("cd ~/other && rm -rf ./*", "-~/other[*]"),
            (
                "for x in a b; do rm ~/other/$x.txt; done",
                "-~/other/a.txt -~/other/b.txt",
            ),
            ("find x -name '*.txt' -delete", "-x[*/*] -x[*.txt]"),
            (
                "find ~/other -name '*.txt' | xargs rm",
                "-~/other[*/*] -~/other[*.txt]",
            ),
            ("rm \"$(cat list)\"", "?"),
            ("rm ~/other/$(cat list)", "-~/other[*/*]"),
            ("rm -rf x/", "-x -x[*]"),
            ("rm -rf x/*/y", "-x[*/y]"),
            ("rm 'x/[id].tsx' x/{a,b}", "-x[[id].tsx] -x/a -x/b"),
            (
                "rm -rf /tmp/x ~/.npm/_cacache ~/.sepulkit/scratch/mine/x",
                "",
            ),
            ("rm -rf \"$(mktemp -d)\"", ""),
            ("shred ~/other/a.txt", ""),
            (
                "echo a > a.txt; echo b >> b.txt; echo c | tee c.txt",
                ">a.txt >c.txt",
            ),
            (
                "sed -i s/a/b/ a.txt; sed -i.bak s/a/b/ b.txt",
                ">a.txt >b.txt.bak",
            ),
            (
                "cp a.txt b.txt; cp -n a.txt c.txt; cp -r x y",
                ">b.txt >b.txt/a.txt (>y/x[*])",
            ),
            (
                "mv a.txt b.txt; mv c.txt /tmp/",
                ">b.txt >b.txt/a.txt >c.txt",
            ),
            (
                "mv a.txt b.txt && rm b.txt",
                "-a.txt -b.txt >b.txt >b.txt/a.txt",
            ),
            (
                "ln -sf a.txt b.txt; ln -s c.txt d.txt; echo x > d.txt",
                "-b.txt -b.txt/a.txt >c.txt >d.txt",
            ),
            ("rsync -a --delete x/ y/", "(>y[*]) -y[*/*] -y/.git"),
            ("unzip -o a.zip -d x", "(>x[*])"),
            (
                "git reset --hard; git clean -fdx",
                "reset ~/project clean ~/project",
            ),
            (
                "for x in */; do git -C $x reset --hard; done",
                "reset ~/project[*]",
            ),
            ("git checkout a.txt", "switch ~/project -a.txt"),
            ("git checkout main a.txt", "switch ~/project -a.txt -main"),
            (
                "git switch -c a; git checkout -b b; git restore --staged .",
                "",
            ),
            (
                "git pull -q; git restore --staged --worktree .",
                "switch ~/project reset ~/project",
            ),
            (
                "mv *.txt x; mv *.txt new; mv x/*/a.txt new",
                "(~~/project) (~~/project[*/a.txt]) (~~/project[*.txt]) >a.txt >new (>new[*]) >new/a.txt (>x[*]) (~x[*/a.txt])",
            ),
            (
                "git -C ~/other checkout main && git merge --abort",
                "switch ~/other -~/other/main reset ~/project",
            ),
            ("git worktree remove ../fix", "-../fix"),
            (
                "for x in a b; do git -C $x clean -fdx; done",
                "clean a clean b",
            ),
            ("git -C */ reset --hard", "reset ~/project[*]"),
            (
                "git stash drop; git branch -D x; git status; git commit -am x",
                "",
            ),
            ("ssh host rm -rf x", ""),
            (
                "docker run -v ~/other:/x alpine rm -rf /x/a /y",
                "-~/other/a",
            ),
            ("python -c \"import os; os.remove('a.txt')\"", "-a.txt"),
            (
                "python -c \"open('a.txt', 'w'); os.remove(name)\"",
                ">a.txt ?",
            ),
            ("python -c \"shutil.rmtree(tempfile.mkdtemp())\"", ""),
        ],
    );
    check(
        Language::PowerShell,
        &[
            (
                "Remove-Item a.txt, ~/other/b.txt -Force",
                "-~/other/b.txt -a.txt",
            ),
            (
                "Get-ChildItem x -Recurse -Filter *.log | Remove-Item",
                "-x[*/*] -x[*.log]",
            ),
            (
                "Get-ChildItem x -Name | % { Remove-Item (Join-Path x $_) }",
                "-x[*/*] -x/x[*/*]",
            ),
            (
                "gci x -Recurse -Include *.a,*.b | Remove-Item; cp x\\* y -Exclude a,.git",
                "-x[*/*] -x[*.a] -x[*.b] (>y[*])",
            ),
            ("Remove-Item (Get-Content list)", "?"),
            (
                "Set-Content a.txt x; Add-Content b.txt x; 'x' > c.txt",
                ">a.txt >c.txt",
            ),
            ("[IO.File]::WriteAllText(\"$PWD\\a.txt\", 'x')", ">a.txt"),
            (
                "Move-Item a.txt b.txt -Force; Rename-Item c.txt d.txt",
                ">b.txt >b.txt/a.txt",
            ),
            (
                "Copy-Item x y -Recurse; Expand-Archive a.zip x -Force",
                "(>x[*]) (>y/x[*])",
            ),
            (
                "robocopy x y; robocopy x z /mir",
                "(>y[*]) (>z[*]) -z[*/*] -z/.git",
            ),
            ("cmd /c \"rd /s /q x & del y\\*.txt\"", "-x -y[*.txt]"),
            ("cmd /c \"del /s /q y\\*.log\"", "-y[*.log] -y[*/*.log]"),
            ("cmd /c del /s/q a.log", "-~/project[*/*a.log] -a.log"),
            (
                "Get-Item x\\* | Move-Item -Destination y",
                "(~x[*]) (>y[*])",
            ),
            (
                "Move-Item *.txt \"new $(x)\"",
                "(~~/project[*.txt]) (>~/project[*/new *]) (>~/project[*/new */*])",
            ),
            ("Move-Item *.txt backup -Force", "(>backup[*])"),
            (
                "for ($i = 1; $i -le 3; $i++) { Remove-Item \"r$i.txt\" }",
                "-~/project[*/r*.txt] -r1.txt",
            ),
            ("1..3 | % { Set-Content \"x/r$_.txt\" a }", "(>x[*/r*.txt])"),
            (
                "Remove-Item x\\* -Include *.log -Recurse",
                "-x[*/*] -x[*.log]",
            ),
            ("git -C ~/other reset --hard", "reset ~/other"),
        ],
    );
}
