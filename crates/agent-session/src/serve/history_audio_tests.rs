use super::*;
use pretty_assertions::{assert_eq, assert_ne};
use std::io::Write;
use std::os::unix::fs::symlink;

const CAP: usize = 16 * 1024 * 1024;

fn ogg(packet: &[u8]) -> Vec<u8> {
    let mut page = b"OggS\0\x02".to_vec();
    page.resize(26, 0);
    page.extend([1, packet.len() as u8]);
    page.extend(packet);
    page
}

fn opus() -> Vec<u8> {
    ogg(b"OpusHead\x01\x01\0\0\x80\xbb\0\0\0\0\0")
}

fn wav(size: usize) -> Vec<u8> {
    let mut data = b"RIFF".to_vec();
    data.extend(((size - 8) as u32).to_le_bytes());
    data.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data");
    data.extend(((size - 44) as u32).to_le_bytes());
    data.resize(size, 0);
    data
}

fn atom(kind: &[u8; 4], contents: &[u8]) -> Vec<u8> {
    let mut bytes = ((8 + contents.len()) as u32).to_be_bytes().to_vec();
    bytes.extend(kind);
    bytes.extend(contents);
    bytes
}

fn mp4(tracks: &[&[u8; 4]]) -> Vec<u8> {
    let mut data = atom(b"ftyp", b"M4A \0\0\0\0isom");
    data.extend(atom(b"mdat", &[0; 32]));
    let mut movie = Vec::new();
    for handler in tracks {
        let mut info = vec![0; 8];
        info.extend(*handler);
        info.extend([0; 13]);
        movie.extend(atom(b"trak", &atom(b"mdia", &atom(b"hdlr", &info))));
    }
    data.extend(atom(b"moov", &movie));
    data
}

impl Fixture {
    fn audio_fixture() -> Self {
        Self::with_prefix("codex", None, "history-audio")
    }

    fn prompt(&self, text: &str) {
        self.append(json!([{"type":"input_text","text":text}]));
    }

    async fn get(&self, history: &str, suffix: &str, auth: bool) -> Response {
        let mut request = Request::get(format!("/history/sessions/{history}/{suffix}"));
        if auth {
            request = request.header(AUTHORIZATION, format!("Bearer {TOKEN}"));
        }
        super::super::super::router(self.state.clone())
            .oneshot(
                request
                    .header("range", "bytes=1-3")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn page(&self, query: &str) -> Value {
        let r = self
            .get(&self.history, &format!("messages?{query}"), true)
            .await;
        assert_eq!(r.status(), StatusCode::OK);
        serde_json::from_slice::<Value>(
            &axum::body::to_bytes(r.into_body(), 256 * 1024)
                .await
                .unwrap(),
        )
        .unwrap()["data"]
            .clone()
    }

    async fn listed(&self) -> Value {
        let page = self.page("direction=latest").await;
        let audio = &page["messages"][0]["audio"];
        assert!(audio.is_array());
        for descriptor in audio.as_array().unwrap() {
            let mut fields = descriptor.as_object().unwrap().clone();
            if let Some(mime) = fields.remove("mime") {
                assert!(matches!(
                    mime.as_str(),
                    Some("audio/ogg" | "audio/wav" | "audio/mpeg" | "audio/mp4")
                ));
                assert!(fields.remove("bytes").unwrap().is_u64());
            }
            assert_eq!(fields.len(), 2);
            for key in ["id", "original_name"] {
                let value = fields[key].as_str().unwrap();
                assert!(!value.is_empty() && !value.contains(['/', '\\']));
            }
        }
        audio.clone()
    }

    async fn fetch(&self, descriptor: &Value) -> Response {
        let id = descriptor["id"].as_str().unwrap();
        self.get(&self.history, &format!("audio/{id}"), true).await
    }

    async fn plays(&self, d: &Value, mime: &str, bytes: &[u8]) {
        assert_eq!(d["bytes"], bytes.len());
        assert_eq!(d["mime"], mime);
        let r = self.fetch(d).await;
        assert_eq!(r.status(), StatusCode::OK);
        for (key, value) in [
            ("content-type", mime),
            ("content-disposition", "inline"),
            ("cache-control", "private, no-store"),
            ("x-content-type-options", "nosniff"),
            ("x-history-audio-role", "user"),
        ] {
            assert_eq!(r.headers()[key], value);
        }
        assert_eq!(r.headers()["content-length"], bytes.len().to_string());
        assert!(
            axum::body::to_bytes(r.into_body(), CAP)
                .await
                .unwrap()
                .as_ref()
                == bytes
        );
    }

    async fn refused(&self, d: &Value, reason: &str) {
        let response = self.fetch(d).await;
        assert_eq!(response.headers()["x-history-audio-role"], "user");
        let code = match reason {
            "deleted" | "not-found" => {
                assert_eq!(response.status(), StatusCode::NOT_FOUND);
                format!("history-audio-{reason}")
            }
            _ => {
                assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
                "history-audio-unavailable".into()
            }
        };
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let error = &serde_json::from_slice::<Value>(&body).unwrap()["error"];
        assert_eq!(error["code"], code);
        if code.ends_with("unavailable") {
            assert_eq!(error["reason"], reason);
        }
        let text = std::str::from_utf8(&body).unwrap();
        assert!(!text.contains('/') && !text.contains(d["original_name"].as_str().unwrap()));
    }
}

#[tokio::test]
async fn bridge_upload_lists_one_path_free_descriptor_and_plays() {
    let f = Fixture::audio_fixture();
    let path = f.upload("own", "123456-voice.ogg", &opus()).await;
    let text = format!("[channel·topic·voice] speech\ncaption\n{}", path.display());
    f.prompt(&text);
    let page = f.refresh().await;
    let row = &page["data"]["messages"][0];
    assert_eq!(row["text"], text);
    let audio = &row["audio"];
    assert_eq!(audio.as_array().map(Vec::len), Some(1));
    let id = audio[0]["id"].as_str().unwrap();
    assert!(id.len() <= 96 && !id.contains('/'));
    let fields: Vec<_> = id.split('.').collect();
    assert_eq!(fields.len(), 4);
    assert_eq!((fields[0].len(), fields[3].len()), (16, 32));
    assert!(
        fields[0]
            .bytes()
            .chain(fields[3].bytes())
            .all(|b| b.is_ascii_hexdigit())
    );
    assert!(fields[1].parse::<u64>().is_ok() && fields[2].parse::<usize>().is_ok());
    assert_eq!(
        *audio,
        json!([{"id":id,"original_name":"123456-voice.ogg","bytes":opus().len(),"mime":"audio/ogg"}])
    );
    f.plays(&audio[0], "audio/ogg", &opus()).await;
}

#[tokio::test]
async fn auth_precedes_lookup_and_unknown_selectors_are_generic() {
    let f = Fixture::audio_fixture();
    assert_eq!(
        f.get(&f.history, "audio/invalid", false).await.status(),
        StatusCode::UNAUTHORIZED
    );
    for id in [
        "invalid",
        "%2Fsecret.ogg",
        &"a".repeat(97),
        "0000000000000000.0.0.00000000000000000000000000000000",
    ] {
        let r = f.get(&f.history, &format!("audio/{id}"), true).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        assert!(r.headers().get("x-history-audio-role").is_none());
        let body = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        assert!(!std::str::from_utf8(&body).unwrap().contains("secret"));
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["error"]["code"],
            "history-audio-not-found"
        );
    }
}

#[tokio::test]
async fn quotes_duplicates_order_cap_and_role_filter() {
    let f = Fixture::audio_fixture();
    let mut text = String::from(
        r"files '/example/one two.OGG' '/example/it'\''s.oga' /example/a.OpUs /example/./a.OpUs /example/b.M4A /example/c.MP3 /example/d.wav https://example.invalid/x.ogg relative.wav /example/video.mp4",
    );
    for i in 0..11 {
        text.push_str(&format!(" /example/{i}.ogg"));
    }
    f.prompt(&text);
    f.prompt("ordinary text");
    f.prompt(
        &crate::notice::NoticeEnvelope::new("mailbox.wake", "agent-session", None)
            .unwrap()
            .encode("notice /example/no.ogg")
            .unwrap(),
    );
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&f.transcript)
        .unwrap();
    for payload in [
        json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"/example/reply.ogg"}]}),
        json!({"type":"message","role":"user","content":[{"type":"input_text","text":"/example/context.ogg"}]}),
        json!({"type":"function_call_output","call_id":"fixture","output":"/example/tool.ogg"}),
    ] {
        writeln!(
            file,
            "{}",
            json!({"type":"response_item","payload":payload})
        )
        .unwrap();
    }
    let page = f.page("parts=v1").await;
    let rows = page["messages"].as_array().unwrap();
    assert!(rows.len() >= 5);
    assert!(rows[1..].iter().all(|row| row.get("audio").is_none()));
    let audio = &rows[0]["audio"];
    assert_eq!(audio.as_array().map(Vec::len), Some(16));
    assert_eq!(
        audio
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["original_name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "one two.OGG",
            "it's.oga",
            "a.OpUs",
            "b.M4A",
            "c.MP3",
            "d.wav",
            "0.ogg",
            "1.ogg",
            "2.ogg",
            "3.ogg",
            "4.ogg",
            "5.ogg",
            "6.ogg",
            "7.ogg",
            "8.ogg",
            "9.ogg"
        ]
    );
}

#[tokio::test]
async fn paging_preserves_file_parts_text_and_ids() {
    let f = Fixture::new();
    let path = f.upload("own", "voice.ogg", &opus()).await;
    let text = format!("caption '{}'", path.display());
    f.prompt(&text);
    f.prompt("later");
    let forward = f.page("direction=forward&limit=1&parts=v1").await;
    let first = &forward["messages"][0];
    assert_eq!(first["text"], text);
    assert_eq!(first["parts"][1]["kind"], "file");
    assert_eq!(first["parts"][1]["original_name"], "voice.ogg");
    assert_eq!(first["audio"][0]["mime"], "audio/ogg");
    for parts in ["", "&parts=v1"] {
        let latest = f.page(&format!("direction=latest&limit=1{parts}")).await;
        let cursor = latest["older_cursor"].as_str().unwrap();
        let page = f
            .page(&format!("direction=older&cursor={cursor}&limit=1{parts}"))
            .await;
        let older = &page["messages"][0];
        assert_eq!(older["id"], first["id"]);
        assert_eq!(older["audio"], first["audio"]);
        assert_eq!(older["text"], text);
    }
}

#[tokio::test]
async fn types_come_from_content_and_malformed_or_video_tracks_fail_closed() {
    let f = Fixture::audio_fixture();
    let mut mp3 = vec![0xff, 0xfb, 0x90, 0x64];
    mp3.resize(417, 0);
    let good = [
        (
            ogg(b"\x01vorbis\0\0\0\0\x02\x44\xac\0\0\0\0\0\0\0\0\0\0\0\0\0\0\xb8\x01"),
            "audio/ogg",
        ),
        (mp3, "audio/mpeg"),
        (mp4(&[b"soun"]), "audio/mp4"),
        (wav(48), "audio/wav"),
    ];
    let bad = [
        b"text".to_vec(),
        ogg(b"notOpus"),
        b"OggS".to_vec(),
        b"ID3".to_vec(),
        b"RIFF1234WAVE".to_vec(),
        atom(b"ftyp", b"M4A \0\0\0\0"),
        mp4(&[b"soun", b"vide"]),
        mp4(&[b"vide"]),
        [opus(), ogg(b"\x80theora")].concat(),
    ];
    let mut paths = Vec::new();
    for bytes in good.iter().map(|v| &v.0).chain(&bad) {
        paths.push(
            f.upload("own", &format!("{}.oga", paths.len()), bytes)
                .await
                .display()
                .to_string(),
        );
    }
    f.prompt(&paths.join(" "));
    let audio = f.listed().await;
    assert_eq!(audio.as_array().unwrap().len(), paths.len());
    for (i, (bytes, mime)) in good.iter().enumerate() {
        f.plays(&audio[i], mime, bytes).await;
    }
    for i in good.len()..paths.len() {
        assert_eq!(audio[i].as_object().unwrap().len(), 2);
        f.refused(&audio[i], "unsupported-type").await;
    }
}

#[tokio::test]
async fn only_regular_files_under_the_owning_attachment_directory_qualify() {
    let f = Fixture::audio_fixture();
    let own = f.upload("own", "owned.ogg", &opus()).await;
    let other = f.upload("other", "other.ogg", &opus()).await;
    let cwd = f._temp.path().join("shared.ogg");
    fs::write(&cwd, opus()).unwrap();
    let dir = own.parent().unwrap();
    let link = dir.join("leaf.ogg");
    symlink(&cwd, &link).unwrap();
    let traversal = dir.join("../attachments").join(own.file_name().unwrap());
    let fifo = dir.join("fifo.ogg");
    let name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: the path is NUL terminated and remains live during the call.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let paths = [other, cwd, link, traversal, fifo];
    f.prompt(&format!(
        "[channel·topic·voice] telegram_message_id=1\n{}",
        paths
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    ));
    let audio = f.listed().await;
    assert_eq!(audio.as_array().unwrap().len(), paths.len());
    for d in audio.as_array().unwrap() {
        assert_eq!(d.as_object().unwrap().len(), 2);
        f.refused(d, "outside-allowed-roots").await;
    }
}

#[tokio::test]
async fn cap_is_inclusive_and_rechecked() {
    let f = Fixture::audio_fixture();
    let path = f.upload("own", "large.wav", &wav(48)).await;
    let bytes = wav(CAP);
    fs::write(&path, &bytes).unwrap();
    f.prompt(path.to_str().unwrap());
    let listed = f.listed().await;
    f.plays(&listed[0], "audio/wav", &bytes).await;
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(&[0])
        .unwrap();
    let large = f.listed().await;
    assert_eq!(large[0].as_object().unwrap().len(), 2);
    f.refused(&large[0], "too-large").await;
}

#[tokio::test]
async fn replay_checks_mtime_replacement_deletion_and_history_without_shifting() {
    let f = Fixture::audio_fixture();
    let a = f.upload("own", "a.ogg", &opus()).await;
    let b = f.upload("own", "b.ogg", &opus()).await;
    f.prompt(&format!("{} {}", a.display(), b.display()));
    let old = f.listed().await;
    let other = provider_history::stable_history_id("codex", None, "other-provider");
    let response = f
        .get(
            &other,
            &format!("audio/{}", old[0]["id"].as_str().unwrap()),
            true,
        )
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let mtime = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(100);
    fs::File::open(&a).unwrap().set_modified(mtime).unwrap();
    f.refused(&old[0], "source-changed").await;
    let changed = f.listed().await;
    assert_ne!(old[0]["id"], changed[0]["id"]);
    let new = a.with_extension("new");
    fs::write(&new, opus()).unwrap();
    fs::File::open(&new).unwrap().set_modified(mtime).unwrap();
    fs::rename(new, &a).unwrap();
    f.refused(&changed[0], "source-changed").await;
    let latest = f.listed().await;
    fs::remove_file(a).unwrap();
    f.refused(&latest[0], "deleted").await;
    f.plays(&old[1], "audio/ogg", &opus()).await;
    let row = fs::read_to_string(&f.transcript)
        .unwrap()
        .replace("fixture-message", "another-message");
    fs::write(&f.transcript, row).unwrap();
    f.refused(&old[1], "not-found").await;
}

#[tokio::test]
async fn symlinked_state_root_permits_owned_audio_and_file_parts() {
    let f = Fixture::new();
    let root = &f.state.context.state_dir;
    let target = f._temp.path().join("private-state");
    fs::rename(root, &target).unwrap();
    symlink(&target, root).unwrap();
    let path = f.upload("own", "voice.ogg", &opus()).await;
    f.prompt(&format!("recording '{}'", path.display()));

    let page = f.refresh().await;
    let message = &page["data"]["messages"][0];
    assert_eq!(message["parts"][1]["kind"], "file");
    let descriptor = &message["audio"][0];
    assert_eq!(descriptor["mime"], "audio/ogg");
    assert_eq!(descriptor["original_name"], "voice.ogg");
    f.plays(descriptor, "audio/ogg", &opus()).await;
}

#[tokio::test]
async fn revoked_binding_and_parent_symlink_deny_even_a_known_selector() {
    let f = Fixture::audio_fixture();
    let path = f.upload("own", "voice.ogg", &opus()).await;
    f.prompt(path.to_str().unwrap());
    let d = &f.listed().await[0];
    let dir = path.parent().unwrap();
    let moved = dir.with_file_name("moved");
    fs::rename(dir, &moved).unwrap();
    symlink(&moved, dir).unwrap();
    f.refused(d, "outside-allowed-roots").await;
    fs::remove_file(dir).unwrap();
    fs::rename(&moved, dir).unwrap();
    fs::remove_file(dir.with_file_name("session.json")).unwrap();
    f.refused(d, "outside-allowed-roots").await;
    assert_eq!(f.listed().await[0].as_object().unwrap().len(), 2);
}
