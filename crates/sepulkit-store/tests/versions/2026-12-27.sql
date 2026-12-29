PRAGMA application_id = 1264936039;
PRAGMA user_version = 1;
CREATE TABLE log (
        seq INTEGER PRIMARY KEY,
        at INTEGER NOT NULL,
        -- The number of the turn it belongs to.
        turn INTEGER,
        kind TEXT NOT NULL,
        body TEXT NOT NULL,
        -- What's large and not needed to show a turn. The last column, so that nobody has to read
        -- past it.
        bulk TEXT
    );
CREATE INDEX stretches ON log (seq) WHERE kind = 'stretch_started';
CREATE TABLE turns (
        number INTEGER PRIMARY KEY,
        id TEXT NOT NULL UNIQUE,
        -- The first and the last record in the log.
        first INTEGER NOT NULL,
        last INTEGER NOT NULL,
        ended TEXT,
        usage TEXT NOT NULL
    );
CREATE TABLE prompts (
        id TEXT PRIMARY KEY,
        hash INTEGER NOT NULL,
        removed INTEGER NOT NULL
    ) WITHOUT ROWID;
CREATE TABLE calls (
        id TEXT PRIMARY KEY,
        seq INTEGER NOT NULL
    ) WITHOUT ROWID;
CREATE TABLE blobs (id TEXT PRIMARY KEY) WITHOUT ROWID;
CREATE TABLE info (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
INSERT INTO log VALUES (1, 1800000000000, NULL, 'model_chosen', '{"model_chosen":{"model":"claude-haiku-5.5","effort":"high","max_input_tokens":1000000,"accepts_images":true}}', NULL);
INSERT INTO log VALUES (2, 1800000002500, NULL, 'prompt_accepted', '{"prompt_accepted":{"id":"00000000-0000-0000-0000-000000000001","message":{"author":"user","parts":[{"text":"Look at this."},{"image":{"blob":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","media_type":"image/png"}}]},"delivery":"queue","extra":{"turn":"turn-1"}}}', NULL);
INSERT INTO log VALUES (3, 1800000002500, 1, 'turn_started', '{"turn_started":{"turn":"00000000-0000-0000-0000-000000000001","message":{"author":"user","parts":[{"text":"Look at this."},{"image":{"blob":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","media_type":"image/png"}}]},"model":"claude-haiku-5.5","effort":"high","extra":{"turn":"turn-1"}}}', NULL);
INSERT INTO log VALUES (4, 1800000002500, 1, 'stretch_started', '{"stretch_started":{"why":"first","system":"","tools":[],"history":[],"cleared":0,"summary":null,"carried":{"model":{"model":"claude-haiku-5.5","effort":"high","max_input_tokens":1000000,"accepts_images":true},"waiting":[],"paused":false,"next":null,"turn":null,"failed":null,"trouble":{"failures":0,"wait":null,"too_long":0,"repair":false},"streak":{"tool":"","arguments":"","calls":0,"failures":0,"hinted":false},"cut_off":0,"tool_states":{},"usage":{"input":0,"cache_read":0,"cache_write":0,"output":0,"cost":null},"reminders":0}}}', '{"why":"first","system":"You are Sepulkit. é","tools":[{"name":"shell","description":"Does shell.","parameters":{"type":"object","properties":{"path":{"type":"string"}}}},{"name":"read","description":"Does read.","parameters":{"type":"object","properties":{"path":{"type":"string"}}}}],"history":[{"user":{"author":"user","parts":[{"text":"Look at this."},{"image":{"blob":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","media_type":"image/png"}}]}}],"cleared":0,"summary":null,"carried":{"model":{"model":"claude-haiku-5.5","effort":"high","max_input_tokens":1000000,"accepts_images":true},"waiting":[],"paused":false,"next":null,"turn":{"id":"00000000-0000-0000-0000-000000000001","started":1800000002500,"stop":null},"failed":null,"trouble":{"failures":0,"wait":null,"too_long":0,"repair":false},"streak":{"tool":"","arguments":"","calls":0,"failures":0,"hinted":false},"cut_off":0,"tool_states":{},"usage":{"input":0,"cache_read":0,"cache_write":0,"output":0,"cost":null},"reminders":0}}');
INSERT INTO log VALUES (5, 1800000003750, NULL, 'prompt_accepted', '{"prompt_accepted":{"id":"00000000-0000-0000-0000-000000000009","message":{"author":"sepulkit","parts":[{"text":"An extension was updated."}]},"delivery":"note","extra":{"turn":"turn-9"}}}', NULL);
INSERT INTO log VALUES (6, 1800000006250, 1, 'replied', '{"replied":{"request":"01a3185c-59c4-7001-910a-2dec89025cc1","reply":{"model":"claude-haiku-5.5","parts":[{"thinking":"Let me see."},{"text":"I''ll look. "},{"tool_call":{"id":"toolu_1","name":"read","arguments":"{\"path\":\"a\", \"b\":1.0}"}},{"tool_call":{"id":"toolu_1","name":"shell","arguments":"{}"}},{"tool_call":{"id":"toolu_1","name":"fly","arguments":"{}"}}],"native":null,"stop":{"other":"pause"},"usage":{"input":1000,"cache_read":900,"cache_write":50,"output":70,"cost":{"nanos":5,"unit":"copilot_ai_credit"}}},"calls":["01a3185c-686a-7001-beeb-8da1658eec67","01a3185c-686a-7002-b893-a2eefb32555e","01a3185c-686a-7003-b1c1-8690ee42c90b"],"thinking":{"0":{"started":1800000005000,"millis":1250}}}}', '{"api":"anthropic-messages","body":[{"type":"thinking","signature":"Zg=="}, {"input":{"b":1.0,"a":"\u00e9"}}]}');
INSERT INTO log VALUES (7, 1800000006250, 1, 'call_ended', '{"call_ended":{"call":"01a3185c-686a-7003-b1c1-8690ee42c90b","end":"not_run","is_error":true,"parts":[{"text":"Not run: there''s no tool called \"fly\". You have: shell, read."}],"details":null,"state":null}}', NULL);
INSERT INTO log VALUES (8, 1800000007500, 1, 'call_started', '{"call_started":{"call":"01a3185c-686a-7001-beeb-8da1658eec67","title":"Do it","read_only":true}}', NULL);
INSERT INTO log VALUES (9, 1800000008750, 1, 'call_ended', '{"call_ended":{"call":"01a3185c-686a-7001-beeb-8da1658eec67","end":"finished","is_error":false,"parts":[],"details":{"exit_code":0},"state":{"folder":"src"},"left_out":{"parts":2624,"details":0}}}', '{"parts":[{"text":"long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long long "},{"image":{"blob":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","media_type":"image/png"}}]}');
INSERT INTO log VALUES (10, 1800000010000, 1, 'approval_wanted', '{"approval_wanted":{"call":"01a3185c-686a-7002-b893-a2eefb32555e","title":"Do it","read_only":false,"reason":"It deletes files.","details":{"wants":["more"]}}}', NULL);
INSERT INTO log VALUES (11, 1800000011250, 1, 'approved', '{"approved":{"call":"01a3185c-686a-7002-b893-a2eefb32555e"}}', NULL);
INSERT INTO log VALUES (12, 1800000011250, 1, 'call_started', '{"call_started":{"call":"01a3185c-686a-7002-b893-a2eefb32555e","title":"Do it","read_only":false}}', NULL);
INSERT INTO log VALUES (13, 1800000012500, 1, 'call_ended', '{"call_ended":{"call":"01a3185c-686a-7002-b893-a2eefb32555e","end":"finished","is_error":false,"parts":[{"text":"gone"},{"image":{"blob":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","media_type":"image/png"}}],"details":{"exit_code":0},"state":{"folder":"src"}}}', NULL);
INSERT INTO log VALUES (14, 1800000012500, 1, 'noted', '{"noted":{"prompt":"00000000-0000-0000-0000-000000000009","message":{"author":"sepulkit","parts":[{"text":"An extension was updated."}]},"why":"prompt"}}', NULL);
INSERT INTO log VALUES (15, 1800000013750, 1, 'request_failed', '{"request_failed":{"failure":{"kind":"connection","message":"It didn''t work."},"retry_at":1800000014826}}', NULL);
INSERT INTO log VALUES (16, 1800000076250, NULL, 'prompt_accepted', '{"prompt_accepted":{"id":"00000000-0000-0000-0000-000000000002","message":{"author":"user","parts":[{"text":"Prompt 2"}]},"delivery":"queue","extra":{"turn":"turn-2"}}}', NULL);
INSERT INTO log VALUES (17, 1800000077500, NULL, 'prompt_accepted', '{"prompt_accepted":{"id":"00000000-0000-0000-0000-000000000003","message":{"author":"user","parts":[{"text":"Prompt 3"}]},"delivery":"queue","extra":{"turn":"turn-3"}}}', NULL);
INSERT INTO log VALUES (18, 1800000078750, NULL, 'prompt_accepted', '{"prompt_accepted":{"id":"00000000-0000-0000-0000-000000000004","message":{"author":"user","parts":[{"text":"Prompt 4"}]},"delivery":"queue","extra":{"turn":"turn-4"}}}', NULL);
INSERT INTO log VALUES (19, 1800000080000, NULL, 'prompts_ordered', '{"prompts_ordered":{"order":["00000000-0000-0000-0000-000000000003","00000000-0000-0000-0000-000000000002","00000000-0000-0000-0000-000000000004"]}}', NULL);
INSERT INTO log VALUES (20, 1800000081250, NULL, 'prompt_removed', '{"prompt_removed":{"id":"00000000-0000-0000-0000-000000000004"}}', NULL);
INSERT INTO log VALUES (21, 1800000082500, 1, 'replied', '{"replied":{"request":"01a3185d-74f8-7001-a099-ec6cd7363ca5","reply":{"model":"claude-haiku-5.5","parts":[{"text":"Done."}],"native":null,"stop":{"other":"pause"},"usage":{"input":1000,"cache_read":900,"cache_write":50,"output":70,"cost":{"nanos":5,"unit":"copilot_ai_credit"}}},"calls":[]}}', NULL);
INSERT INTO log VALUES (22, 1800000082500, 1, 'turn_ended', '{"turn_ended":{"turn":"00000000-0000-0000-0000-000000000001","end":"completed"}}', NULL);
INSERT INTO log VALUES (23, 1800000082500, 2, 'turn_started', '{"turn_started":{"turn":"00000000-0000-0000-0000-000000000003","message":{"author":"user","parts":[{"text":"Prompt 3"}]},"model":"claude-haiku-5.5","effort":"high","extra":{"turn":"turn-3"}}}', NULL);
INSERT INTO log VALUES (24, 1800000083750, 2, 'turn_ended', '{"turn_ended":{"turn":"00000000-0000-0000-0000-000000000003","end":{"failed":{"kind":"sign_in_needed","message":"It didn''t work."}}}}', NULL);
INSERT INTO log VALUES (25, 1800000085000, 2, 'turn_resumed', '{"turn_resumed":{"turn":"00000000-0000-0000-0000-000000000003"}}', NULL);
INSERT INTO log VALUES (26, 1800000088750, 2, 'stop_wanted', '{"stop_wanted":{"turn":"00000000-0000-0000-0000-000000000003"}}', NULL);
INSERT INTO log VALUES (27, 1800000088750, 2, 'cut_short', '{"cut_short":{"request":"01a3185d-9c08-7001-8917-18de357e3da8","reply":{"model":"claude-haiku-5.5","parts":[{"thinking":"Well"},{"text":"I was about to"}],"native":null,"stop":{"other":"stopped"},"usage":null},"thinking":{"0":{"started":1800000086250,"millis":1250}}}}', NULL);
INSERT INTO log VALUES (28, 1800000088750, 2, 'noted', '{"noted":{"prompt":null,"message":{"author":"sepulkit","parts":[{"text":"The user stopped you here. Don''t go on with this unless they ask for it."}]},"why":"stopped"}}', NULL);
INSERT INTO log VALUES (29, 1800000088750, 2, 'turn_ended', '{"turn_ended":{"turn":"00000000-0000-0000-0000-000000000003","end":"stopped"}}', NULL);
INSERT INTO log VALUES (30, 1800000090000, NULL, 'model_chosen', '{"model_chosen":{"model":"gpt-6-luna","effort":null,"max_input_tokens":1000000,"accepts_images":true}}', NULL);
INSERT INTO log VALUES (31, 1800000091250, NULL, 'prompt_accepted', '{"prompt_accepted":{"id":"00000000-0000-0000-0000-000000000005","message":{"author":"user","parts":[{"text":"Prompt 5"}]},"delivery":"steer","extra":{"turn":"turn-5"}}}', NULL);
INSERT INTO log VALUES (32, 1800000091250, 3, 'turn_started', '{"turn_started":{"turn":"00000000-0000-0000-0000-000000000005","message":{"author":"user","parts":[{"text":"Prompt 5"}]},"model":"gpt-6-luna","effort":null,"extra":{"turn":"turn-5"}}}', NULL);
INSERT INTO log VALUES (33, 1800000091250, 3, 'consulted', '"consulted"', NULL);
INSERT INTO log VALUES (34, 1800000092500, 3, 'noted', '{"noted":{"prompt":null,"message":{"author":"sepulkit","parts":[{"text":"There are new tools."}]},"why":"news"}}', NULL);
INSERT INTO log VALUES (35, 1800000092500, 3, 'noted', '{"noted":{"prompt":null,"message":{"author":"sepulkit","parts":[{"text":"An extension says: Hello."}]},"why":"advice"}}', NULL);
INSERT INTO log VALUES (36, 1800000093750, 3, 'replied', '{"replied":{"request":"01a3185d-b954-7001-a775-dc7701564f61","reply":{"model":"claude-haiku-5.5","parts":[{"tool_call":{"id":"toolu_1","name":"shell","arguments":"{\"path\":\"b\"}"}}],"native":null,"stop":{"other":"pause"},"usage":{"input":1000,"cache_read":900,"cache_write":50,"output":70,"cost":{"nanos":5,"unit":"copilot_ai_credit"}}},"calls":["01a3185d-be36-7001-9afc-d44d14cf8bfe"]}}', '{"api":"anthropic-messages","body":[1.50]}');
INSERT INTO log VALUES (37, 1800000095000, 3, 'call_started', '{"call_started":{"call":"01a3185d-be36-7001-9afc-d44d14cf8bfe","title":"Do it","read_only":false}}', NULL);
INSERT INTO turns VALUES (1, '00000000-0000-0000-0000-000000000001', 3, 22, '{"end":"completed","millis":80000}', '{"input":2000,"cache_read":1800,"cache_write":100,"output":140,"cost":{"nanos":10,"unit":"copilot_ai_credit"}}');
INSERT INTO turns VALUES (2, '00000000-0000-0000-0000-000000000003', 23, 29, '{"end":"stopped","millis":6250}', '{"input":0,"cache_read":0,"cache_write":0,"output":0,"cost":null}');
INSERT INTO turns VALUES (3, '00000000-0000-0000-0000-000000000005', 32, 37, NULL, '{"input":1000,"cache_read":900,"cache_write":50,"output":70,"cost":{"nanos":5,"unit":"copilot_ai_credit"}}');
INSERT INTO prompts VALUES ('00000000-0000-0000-0000-000000000001', 554443659003478154, 0);
INSERT INTO prompts VALUES ('00000000-0000-0000-0000-000000000002', 5825290169931045834, 0);
INSERT INTO prompts VALUES ('00000000-0000-0000-0000-000000000003', 323123650275780237, 0);
INSERT INTO prompts VALUES ('00000000-0000-0000-0000-000000000004', 5580090583953062916, 1);
INSERT INTO prompts VALUES ('00000000-0000-0000-0000-000000000005', -5053929709609698553, 0);
INSERT INTO prompts VALUES ('00000000-0000-0000-0000-000000000009', 2275718474320512521, 0);
INSERT INTO calls VALUES ('01a3185c-686a-7001-beeb-8da1658eec67', 9);
INSERT INTO calls VALUES ('01a3185c-686a-7002-b893-a2eefb32555e', 13);
INSERT INTO calls VALUES ('01a3185c-686a-7003-b1c1-8690ee42c90b', 7);
INSERT INTO blobs VALUES ('0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef');
INSERT INTO info VALUES ('created', '1800000000000');
INSERT INTO info VALUES ('extra:read', 'false');
INSERT INTO info VALUES ('folder', '"somewhere"');
INSERT INTO info VALUES ('id', '"00000000-0000-0000-0000-000000005e55"');
INSERT INTO info VALUES ('now', '{"changed":1800000095000,"status":"working","unfinished":true}');
INSERT INTO info VALUES ('title', '"Everything"');
