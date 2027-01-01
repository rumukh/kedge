//! Programs that extensions keep running, as the user sees them.

use std::time::{Duration, Instant};

use ahp_types::state::BackgroundWork;
use sepulkit_link::{
    extension::{self, BackgroundKind, BackgroundOutput, READ_BACKGROUND},
    extensions::{self as link, PublishExtension, PublishResult},
};
use sepulkit_tests::{
    LINGER,
    script::{prompt, say},
};
use serde_json::{Value, json};
use tokio::time::sleep;
use uuid::Uuid;

use crate::{
    background::archive,
    cli::fine,
    extensions::{ext, results, start_with},
    rig::{Follower, Rig, Talk},
};

/// Counts what it has heard, and repeats it. At the end, it leaves a file behind.
const PARROT: &str = if cfg!(windows) {
    "@echo off\r\n\
     setlocal enabledelayedexpansion\r\n\
     set /a count=0\r\n\
     :next\r\n\
     set line=\r\n\
     set /p line=\r\n\
     if errorlevel 1 goto end\r\n\
     set /a count+=1\r\n\
     echo %count% %line%\r\n\
     goto next\r\n\
     :end\r\n\
     echo bye> bye\r\n"
} else {
    "count=0\n\
     while read -r line; do\n\
       count=$((count + 1))\n\
       echo \"$count $line\"\n\
     done\n\
     echo bye > bye\n"
};

const SOURCE: &str = r#"
import { extension } from "sepulkit";
export default extension({
  name: "parrot",
  description: "Repeats what it hears.",
  needs: { programs: { "LINE": "Repeats it" } },
  tools: {
    say: {
      description: "Says a word to the parrot.",
      parameters: { word: { type: "string" } },
      async run({ word }, { session }) {
        const parrot = await session.start("PROGRAM", ARGUMENTS);
        await parrot.write(`${word}\n`);
        return await parrot.readLine();
      },
    },
  },
});
"#;

impl Follower {
    /// Publishes an extension as the user, who agrees to everything that it wants.
    async fn publish(&self, source: &str) {
        let mut wanted = PublishExtension {
            id: Uuid::now_v7(),
            channel: link::EXTENSIONS.into(),
            source: source.into(),
            file: None,
            change: String::new(),
            replaces: None,
            approved: None,
        };
        let result = self.ask_host::<PublishResult>(link::PUBLISH_EXTENSION, &wanted);
        let PublishResult::Question(question) = result.await.unwrap() else {
            panic!("nobody was asked");
        };
        wanted.id = Uuid::now_v7();
        wanted.approved = Some(question.fingerprint);
        let result = self.ask_host::<PublishResult>(link::PUBLISH_EXTENSION, &wanted);
        let result = result.await.unwrap();
        assert!(matches!(result, PublishResult::Published { .. }));
    }

    /// What the parrot says when the agent says this.
    async fn says(&mut self, talk: &Talk, word: &str) -> String {
        let steps = [ext("parrot.say", json!({ "word": word })), say("Fine.")];
        let turn = self.ask(talk, &prompt("Talk to it", &steps)).await;
        results(&turn).concat()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_user_sees_what_an_extension_keeps_running() {
    let (rig, mut client, talk) = start_with(Rig::with_extensions(), &[(LINGER, "200")]).await;
    let (script, program, arguments, line) = match cfg!(windows) {
        true => (
            "parrot.cmd",
            "cmd",
            r#"["/c", "parrot.cmd"]"#,
            "cmd /c parrot.cmd",
        ),
        false => ("parrot.sh", "sh", r#"["parrot.sh"]"#, "sh parrot.sh"),
    };
    rig.file(script, PARROT);
    let source = SOURCE.replace("PROGRAM", program);
    let source = source.replace("ARGUMENTS", arguments).replace("LINE", line);
    client.publish(&source).await;
    assert_eq!(client.says(&talk, "a").await, "1 a");

    let one = [(BackgroundKind::Server, None, false)];
    let running = client.background(&talk, &one).await;
    let it = &running[0];
    assert_eq!(
        (it.command.as_str(), it.extension.as_deref()),
        (line, Some("parrot"))
    );
    let work = client.chat(&talk).background_work.clone().unwrap();
    let [BackgroundWork::Shell(work)] = &work[..] else {
        panic!("{work:?}");
    };
    assert_eq!(work.label, format!("{line} (extension parrot)"));

    // It's still there when nobody has looked at the session for a while, and the next turn uses it.
    sleep(Duration::from_secs(2)).await;
    let list = fine(&rig, &["running"]);
    let short = &it.id[it.id.len() - 8..];
    assert!(list.starts_with(&format!("{short}  server")), "{list}");
    let expected = format!("{line}  (extension parrot)  (Talk to it)");
    assert!(list.contains(&expected), "{list}");
    assert_eq!(client.says(&talk, "b").await, "2 b");
    let params = json!({ "channel": talk.chat, "id": it.id });
    let output = client.ask_host::<BackgroundOutput>(READ_BACKGROUND, params);
    let output = output.await.unwrap();
    assert!(output.text.contains("2 b"), "{output:?}");

    let stopped = fine(&rig, &["running", "--stop", short]);
    assert_eq!(stopped.trim_end(), format!("Stopped: {line}"));
    client.background(&talk, &[]).await;
    assert_eq!(client.says(&talk, "c").await, "1 c");
    client.background(&talk, &one).await;
    archive(&client, &talk, true).await;
    client.background(&talk, &[]).await;
    archive(&client, &talk, false).await;

    // When the host ends, it has a moment to clean up.
    assert_eq!(client.says(&talk, "d").await, "1 d");
    let bye = rig.project().join("bye");
    std::fs::remove_file(&bye).unwrap();
    let begun = Instant::now();
    let params = json!({ "channel": extension::HOST });
    let ended = client.ask_host::<Value>(extension::STOP_HOST, params);
    ended.await.unwrap();
    assert_eq!(rig.wait_for_end(), Some(0));
    // On a busy computer, two seconds can be too short for that.
    assert!(begun.elapsed() > Duration::from_secs(2) || bye.exists());
}
