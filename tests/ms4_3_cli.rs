/*
 * Page injector for kwgt/luwiki
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */

//!
//! 実CLIから確定計画・Wiki投入・最終報告までの代表的な接続試験
//!

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;

use tempfile::TempDir;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

#[path = "support/cli_http.rs"]
mod cli_http;

use cli_http::{Reply, Server};

// この系列だけの固定dummy識別子。実資格情報は使用しない。
const ID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const NEW: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAZ";
const PRIOR: &str = "01ARZ3NDEKTSV4RRFFQ69G5FB0";
const TOKEN: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAW";
const TOKEN2: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAX";
const TOKEN3: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAY";
const BODY: &[u8] = b"\xef\xbb\xbfunique-page-body\r\n";

///
/// 順序を意図的に指定した合成ZIPを作る。
///
/// # 引数
/// * `entries` - 生のentry名と本文bytes
///
/// # 戻り値
/// CLIが読了するまで保持する所有者とパス
///
fn archive(entries: &[(&str, &[u8])]) -> (TempDir, PathBuf) {
    let area = tempfile::tempdir().unwrap();
    let path = area.path().join("input.zip");
    let mut zip = ZipWriter::new(File::create(&path).unwrap());
    for (name, body) in entries {
        zip.start_file(format!("root/{name}"), SimpleFileOptions::default())
            .unwrap();
        zip.write_all(body).unwrap();
    }
    if entries.is_empty() {
        zip.add_directory("root/", SimpleFileOptions::default()).unwrap();
    }
    zip.finish().unwrap();
    (area, path)
}

///
/// ダミー設定と専用loopbackだけで実CLIを起動する。
///
/// # 概要
/// ユーザーの認証・Git・proxy環境を渡さず、出力I/O失敗も子内で再現する。
///
/// # 引数
/// * `input` - 合成ZIPまたは一時ローカルGit
/// * `server` - この試験専用のREST応答列
/// * `mode` - 製品の衝突モード
/// * `warning` - CLI秘密指定の起動警告を加えるか
/// * `failed_output` - 失敗させる出力先。stdout/stderrだけを扱う。
///
/// # 戻り値
/// 子の終了状態と回収できた出力
///
fn execute(input: &Path, server: &Server, mode: &str, warning: bool,
    failed_output: Option<&str>) -> Output
{
    execute_configured(input, server, Some(mode), "", true, warning,
        failed_output)
}

///
/// CLI/TOMLのモード指定と表示方法を選んで実CLIを起動する。
/// # 引数
/// * `input` - 入力ZIPまたはGitのパス
/// * `server` - 模擬Wikiの応答列
/// * `mode` - CLIに指定する衝突モード
/// * `config_tail` - 共通のTOML設定へ追記する内容
/// * `verbose` - 詳細出力を有効にするか
/// * `warning` - CLI秘密指定の起動警告を加えるか
/// * `failed_output` - 失敗させる出力先
///
/// # 戻り値
/// 子の終了状態と回収できた出力
///
fn execute_configured(input: &Path, server: &Server, mode: Option<&str>,
    config_tail: &str, verbose: bool, warning: bool,
    failed_output: Option<&str>) -> Output
{
    let (_area, mut command) = configured_command(input, server, mode,
        config_tail, verbose);
    /*
     * 製品に試験用設定を増やさず実出力のI/O失敗を注入する
     */
    if warning { command.args(["--token", "unique-cli-secret"]); }
    match failed_output {
        Some("stdout") => {
            command.stdout(Stdio::from(File::create("/dev/full").unwrap()));
        }
        Some("stderr") => {
            command.stderr(Stdio::from(File::create("/dev/full").unwrap()));
        }
        None => {}
        _ => panic!("未定義の試験出力先"),
    }
    command.output().unwrap()
}

///
/// 同じ試験設定で起動・出力取得の方法を選べる子コマンドを用意する。
///
/// # 引数
/// * `input` - 入力ZIPまたはGitのパス
/// * `server` - 模擬Wikiの応答列
/// * `mode` - CLIに指定する衝突モード
/// * `config_tail` - 共通のTOML設定へ追記する内容
/// * `verbose` - 詳細出力を有効にするか
///
/// # 戻り値
/// 設定ファイルの所有者と起動前の実CLIコマンド。
///
fn configured_command(input: &Path, server: &Server, mode: Option<&str>,
    config_tail: &str, verbose: bool) -> (TempDir, Command)
{
    let area = tempfile::tempdir().unwrap();
    let config = area.path().join("config.toml");
    fs::write(&config, format!("[server]\ntoken='unique-wiki-secret'\n\
        [limits]\nmax_processing_seconds=10\n{config_tail}")).unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    /*
     * 全子プロセスで実設定・資格情報・proxyの影響を遮断する
     */
    let mut command = Command::new(env!("CARGO_BIN_EXE_luwiki-injector"));
    command.arg("--config-path").arg(config).args(["--prefix", "/fixture"])
        .arg(input).arg(&server.url).stdin(Stdio::null())
        .env("XDG_CONFIG_HOME", area.path()).env("RUST_LOG", "trace");
    if verbose { command.arg("--verbose"); }
    if let Some(mode) = mode { command.args(["--mode", mode]); }
    for name in ["LUWIKI_URL", "LUWIKI_TOKEN", "LUWIKI_USER", "LUWIKI_PASSWORD",
        "GITHUB_TOKEN", "GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR",
        "GIT_INDEX_FILE", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY",
        "http_proxy", "https_proxy", "all_proxy"]
    { command.env_remove(name); }
    (area, command)
}

///
/// stdout/stderrの分離と本文・資格情報・lock token非露出を確認する。
///
/// # 引数
/// * `output` - 子プロセスの出力
///
/// # 戻り値
/// 検証済みのstdout/stderr文字列
///
fn text(output: &Output) -> (String, String) {
    let stdout = String::from_utf8(output.stdout.clone()).unwrap();
    let stderr = String::from_utf8(output.stderr.clone()).unwrap();
    for secret in ["unique-wiki-secret", "unique-cli-secret",
        "unique-page-body", "raw-private", TOKEN, TOKEN2, TOKEN3]
    {
        assert!(!stdout.contains(secret));
        assert!(!stderr.contains(secret));
    }
    assert!(!stdout.contains("warning:"));
    assert!(!stdout.contains("error:"));
    assert!(!stderr.contains("result: exit="));
    (stdout, stderr)
}

///
/// 確定IDを完全JSONで返す。
///
/// # 引数
/// * `id` - 合成ID
/// * `draft` - lock付き201を返すか
///
/// # 戻り値
/// path照会またはdraft作成の応答
///
fn identity(id: &str, draft: bool) -> Reply {
    let body = format!("{{\"id\":\"{id}\"}}");
    if draft { Reply::new(201, body.as_bytes()).locked(TOKEN) }
    else { Reply::new(200, body.as_bytes()) }
}

///
/// 一件の正常新規作成、またはPUT異常までの応答列を作る。
///
/// 完全なエラーJSONを返し、不正応答ProtocolとHTTP失敗を混同しない。
///
/// # 引数
/// * `status` - 本文PUTの応答status
///
/// # 戻り値
/// lookup→POST→renew→PUTの四応答
///
fn creation(status: u16) -> Vec<Reply> {
    let body: &[u8] = if status == 204 { b"" } else { b"{}" };
    vec![Reply::new(404, b"{}"), identity(ID, true),
        Reply::new(204, b"").locked(TOKEN2), Reply::new(status, body)]
}

///
/// 旧IDの完全metadataを返す。
///
/// # 引数
/// * `deleted` - 削除済みの観測か
/// * `locked` - lockの観測
///
/// # 戻り値
/// 固定path/revisionのmetadata応答
///
fn metadata(deleted: bool, locked: bool) -> Reply {
    let kind = if deleted { "last_deleted" } else { "current" };
    Reply::new(200, format!("{{\"page_info\":{{\"path\":{{\"kind\":\"{kind}\",\
        \"value\":\"/fixture/a\"}},\"deleted\":{deleted},\"locked\":{locked}}},\
        \"revision_info\":{{\"revision\":7}}}}").as_bytes())
}

///
/// 既存ページのPUT/DELETEまでの通常操作列を作る。
///
/// DELETE500の条件付き再作成へ進める完全なエラーJSONを返す。
///
/// # 引数
/// * `status` - 最後の変更操作のstatus
///
/// # 戻り値
/// 十要求分の応答列
///
fn existing(status: u16) -> Vec<Reply> {
    let body: &[u8] = if status == 204 { b"" } else { b"{}" };
    vec![identity(ID, false), metadata(false, false),
        Reply::new(200, b"before"),
        Reply::new(204, b"").locked(TOKEN),
        Reply::new(204, b"").locked(TOKEN2), metadata(false, true),
        identity(ID, false), Reply::new(200, b"before"),
        Reply::new(204, b"").locked(TOKEN3), Reply::new(status, body)]
}

///
/// 版スキップの後にも作成へ進むことと、更新時に元bytesを送ることを確認する。
///
/// # 注記
/// 不正なソース版を持つ既存ページの次に版のないページを新規作成する。
/// 別の実行では有効で新しい版を既存のロック付きPUT経路へ通す。
///
/// # 戻り値
/// なし。スキップ理由、確定結果、要求列、送信本文が不一致なら失敗する。
///
#[test]
fn version_compare_skips_bad_version_and_uses_existing_write_paths() {
    let (_area, path) = archive(&[
        ("a.md", b"---\nversion: +1\n---\ninput"),
        ("b.md", BODY),
    ]);
    let mut replies = vec![identity(ID, false), metadata(false, false),
        Reply::new(200, b"---\nversion: 1\n---\nwiki")];
    replies.extend(creation(204));
    let server = Server::new(replies);
    let output = execute(&path, &server, "version_compare", false, None);
    let (stdout, stderr) = text(&output);
    /*
     * 不正版は書き込まず、次のページを新規作成する
     */
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(stdout.contains("created=1 skipped=1 updated=0 recreated=0"));
    let outcome = "outcome=SkippedVersion reason=source_version_invalid";
    assert!(stdout.lines().any(|line| {
        line.starts_with("page=/fixture/a ") && line.contains(outcome)
    }));
    server.inspect(|requests| {
        assert_eq!(requests.iter().map(|v| v.method.as_str())
            .collect::<Vec<_>>(),
            ["GET", "GET", "GET", "GET", "POST", "PUT", "PUT"]);
        assert_eq!(requests[6].body, BODY);
    });

    /*
     * 新しい版の本文を、既存の再照合を経てそのまま更新する
     */
    let before = b"---\nversion: 1.2\n---\nbefore";
    let source = b"---\r\nversion: 1.10\r\n---\r\nnew\r\n";
    let (_area, path) = archive(&[("a.md", source)]);
    let mut replies = existing(204);
    replies[2] = Reply::new(200, before);
    replies[7] = Reply::new(200, before);
    let server = Server::new(replies);
    let output = execute(&path, &server, "vercomp", false, None);
    let (stdout, stderr) = text(&output);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(stdout.contains("created=0 skipped=0 updated=1 recreated=0"));
    server.inspect(|requests| {
        assert_eq!(requests.iter().map(|v| v.method.as_str())
            .collect::<Vec<_>>(),
            ["GET", "GET", "GET", "POST", "PUT", "GET", "GET", "GET",
                "PUT", "PUT"]);
        assert_eq!(requests[9].body, source);
        assert!(requests[9].lock_auth);
    });
}

///
/// 版の比較結果と入力版の異常を、別の理由で表示することを確認する。
///
/// # 注記
/// 同値・旧版・ソース欠落・形式不正を設定ファイルから実行し、
/// 通常の標準エラー出力と詳細レポートを照合する。
///
/// # 戻り値
/// なし。終了状態、要求列やスキップ理由が不一致なら失敗する。
///
#[test]
fn version_compare_reports_equal_older_and_invalid_or_missing_source() {
    let cases: &[(&[u8], &[u8], &str, &str)] = &[
        (b"---\nversion: 01\n---\ninput",
            b"---\nversion: '1.0.0'\n---\nwiki", "versions_equal",
            "Wikiと入力のバージョンが同じため、更新をスキップしました。"),
        (b"---\nversion: 0.0.0\n---\ninput",
            b"---\nversion: 0.0.0\n---\nwiki", "versions_equal",
            "Wikiと入力のバージョンが同じため、更新をスキップしました。"),
        (b"---\nversion: 1.2\n---\ninput",
            b"---\nversion: 1.10\n---\nwiki", "source_version_older",
            "Wikiのバージョンが入力より新しいため、更新をスキップしました。"),
        (b"---\nversion: |-\n  1.0.0\n---\ninput",
            b"---\nkey: &k version\n? *k\n: 2.0.0\n---\nwiki",
            "source_version_older",
            "Wikiのバージョンが入力より新しいため、更新をスキップしました。"),
        (b"---\nversion: !!str 1\n---\ninput",
            b"---\nbase: &v 1.0.0\nversion: *v\n---\nwiki", "versions_equal",
            "Wikiと入力のバージョンが同じため、更新をスキップしました。"),
        (b"---\nversion: 1..2\n---\ninput",
            b"---\nversion: 1.10\n---\nwiki", "source_version_invalid",
            "変更しませんでした。入力の version が不正です。"),
        (b"input", b"---\nversion: 1\n---\nwiki", "source_version_missing",
            "変更しませんでした。入力に version がありません。"),
        (b"input", b"wiki", "source_version_missing",
            "変更しませんでした。入力に version がありません。"),
    ];
    for &(source, wiki, reason, message) in cases {
        for (verbose, config) in [(false, "[page]\nmode='version_compare'\n"),
            (true, "[page]\nmode='vercomp'\n")]
        {
            /*
             * 理由の文面を表示モードごとに確認し、書き込み要求がないことを検査する
             */
            let (_area, path) = archive(&[("a.md", source)]);
            let server = Server::new(vec![identity(ID, false),
                metadata(false, false), Reply::new(200, wiki)]);
            let output = execute_configured(&path, &server, None, config,
                verbose, false, None);
            let (stdout, stderr) = text(&output);
            assert_eq!(output.status.code(), Some(0), "{stderr}");
            let expected = format!("root/a.md : {message}");
            if verbose {
                assert!(stdout.contains("created=0 skipped=1 updated=0"));
                assert!(stdout.contains(&expected), "{stdout}");
                assert!(stdout.contains(&format!(
                    "outcome=SkippedVersion reason={reason}")), "{stdout}");
            } else {
                assert!(stdout.is_empty(), "{stdout}");
                assert!(stderr.contains(&expected), "{stderr}");
            }
            server.inspect(|requests| {
                assert_eq!(requests.iter().map(|v| v.method.as_str())
                    .collect::<Vec<_>>(), ["GET", "GET", "GET"]);
            });
        }
    }
}

///
/// 既存ページの版キー欠落時にロック付きPUTまで進むことを確認する。
///
/// # 注記
/// TOMLのerrorをCLIで上書きし、取得・再照合後の送信を確認する。
///
/// # 戻り値
/// なし。更新結果や送信本文が不一致なら失敗する。
///
#[test]
fn version_compare_updates_wiki_without_version_and_overrides_config() {
    let source = b"---\r\nversion: 0\r\n---\r\ninput";
    let (_area, path) = archive(&[("a.md", source)]);
    let server = Server::new(existing(204));
    let output = execute_configured(&path, &server, Some("vercomp"),
        "[page]\nmode='error'\n", true, false, None);
    let (stdout, stderr) = text(&output);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(stdout.contains("created=0 skipped=0 updated=1 recreated=0"));
    server.inspect(|requests| {
        assert_eq!(requests.iter().map(|v| v.method.as_str())
            .collect::<Vec<_>>(),
            ["GET", "GET", "GET", "POST", "PUT", "GET", "GET", "GET",
                "PUT", "PUT"]);
        assert_eq!(requests[9].body, source);
        assert!(requests[9].lock_auth);
    });
}

///
/// 片側の不正なfront matterをスキップして後続ページへ進む。
///
/// # 注記
/// ソースとWikiそれぞれで重複・解析不能を発生させ、
/// 対象ページの理由を出力し、次の新規ページだけを作成する。
///
/// # 戻り値
/// なし。理由の分類、後続処理や要求列が不一致なら失敗する。
///
#[test]
fn version_compare_continues_after_duplicate_and_malformed_front_matter() {
    let valid: &[u8] = b"---\nversion: 1\n---\nvalid";
    let duplicate: &[u8] = b"---\nversion: 1\n'version': 1\n---\n";
    let malformed: &[u8] = b"---\nversion: 1\nbad: [\n---\n";
    let invalid: &[u8] = b"---\nversion: [1]\n---\n";
    let cases = [
        (duplicate, valid, "source_version_duplicate"),
        (malformed, valid, "source_front_matter_malformed"),
        (valid, duplicate, "wiki_version_duplicate"),
        (valid, malformed, "wiki_front_matter_malformed"),
        (valid, invalid, "wiki_version_invalid"),
    ];
    for (source, wiki, reason) in cases {
        /*
         * 先に既存のaをスキップし、後続のbだけを新規作成する
         */
        let (_area, path) = archive(&[("a.md", source), ("b.md", BODY)]);
        let mut replies = vec![identity(ID, false), metadata(false, false),
            Reply::new(200, wiki)];
        replies.extend(creation(204));
        let server = Server::new(replies);
        let output = execute_configured(&path, &server,
            Some("version_compare"), "", false, false, None);
        let (stdout, stderr) = text(&output);
        assert_eq!(output.status.code(), Some(0), "{stderr}");
        assert!(stdout.is_empty(), "{stdout}");
        let expected = match reason {
            "source_version_duplicate" => "入力の version が重複しています",
            "source_front_matter_malformed" => "入力のfront matterを解析できません",
            "wiki_version_duplicate" => "Wikiの version が重複しています",
            "wiki_front_matter_malformed" => "Wikiのfront matterを解析できません",
            "wiki_version_invalid" => "Wikiの version が不正です",
            _ => panic!("unexpected skip fixture: {reason}"),
        };
        assert!(stderr.contains(&format!("root/a.md : 変更しませんでした。{expected}")),
            "{stderr}");
        server.inspect(|requests| {
            assert_eq!(requests.iter().map(|v| v.method.as_str())
                .collect::<Vec<_>>(),
                ["GET", "GET", "GET", "GET", "POST", "PUT", "PUT"]);
            assert_eq!(requests[6].body, BODY);
        });
    }
}

///
/// 再照合の本文変更と事前の本文取得失敗が更新を止めることを確認する。
///
/// # 注記
/// 版が同じ別本文へ変化した場合と、既存IDの本文GETが404の場合を試す。
///
/// # 戻り値
/// なし。変更要求や版スキップに進んだ場合は失敗する。
///
#[test]
fn version_compare_stops_on_conflict_and_source_read_failure() {
    let source = b"---\nversion: 2\n---\ninput";
    let before = b"---\nversion: 1\n---\nbefore";
    let (_area, path) = archive(&[("a.md", source)]);
    /*
     * ロック後に版が同じ別本文を受け取り、旧ページのロックだけ解除する
     */
    let mut replies = existing(204);
    replies[2] = Reply::new(200, before);
    replies[7] = Reply::new(200, b"---\nversion: 1\n---\nchanged");
    replies.truncate(8);
    replies.push(Reply::new(204, b""));
    let server = Server::new(replies);
    let output = execute(&path, &server, "version_compare", false, None);
    let (stdout, stderr) = text(&output);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stdout.contains("failed=1"));
    assert!(stderr.contains("category=Conflict"));
    server.inspect(|requests| {
        assert_eq!(requests.iter().map(|v| v.method.as_str())
            .collect::<Vec<_>>(),
            ["GET", "GET", "GET", "POST", "PUT", "GET", "GET", "GET",
                "DELETE"]);
        assert!(requests[8].target.ends_with("/lock"));
    });

    /*
     * 初回lookupで確定した既存IDの本文エラーを欠落と区別する
     */
    let server = Server::new(vec![identity(ID, false),
        metadata(false, false), Reply::new(404, b"{}")]);
    let output = execute(&path, &server, "version_compare", false, None);
    let (stdout, stderr) = text(&output);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stdout.contains("created=0 skipped=0 updated=0 recreated=0"));
    assert!(stdout.contains("failed=1"));
    server.inspect(|requests| {
        assert_eq!(requests.iter().map(|v| v.method.as_str())
            .collect::<Vec<_>>(), ["GET", "GET", "GET"]);
        assert!(requests[2].target.ends_with("/source"));
    });
}

///
/// 版比較モードのPUT応答喪失を、送信した全文の照合で判定する。
///
/// # 注記
/// PUTを受信した接続を応答前に閉じ、再照合で同一または同版の別本文を返す。
///
/// # 戻り値
/// なし。本文不一致を適用済みとした場合や再送した場合は失敗する。
///
#[test]
fn version_compare_reconciles_lost_put_by_exact_body() {
    let before = b"---\nversion: 1\n---\nbefore";
    let source = b"---\nversion: 2\n---\ninput";
    let different = b"---\nversion: 2\n---\nother";
    let (_area, path) = archive(&[("a.md", source)]);
    for (observed, exit) in [(&source[..], 3), (&different[..], 1)] {
        /*
         * 通常の更新経路から応答喪失時の単回照合へ進める
         */
        let mut replies = existing(204);
        replies[2] = Reply::new(200, before);
        replies[7] = Reply::new(200, before);
        replies[9] = Reply::disconnect();
        replies.extend([identity(ID, false), metadata(false, false),
            Reply::new(200, observed)]);
        let server = Server::new(replies);
        let output = execute(&path, &server, "vercomp", false, None);
        let (stdout, stderr) = text(&output);
        assert_eq!(output.status.code(), Some(exit), "{stderr}");
        assert_eq!(stdout.contains("outcome=AppliedWithWarning"), exit == 3);
        assert_eq!(stdout.contains("failed=1"), exit == 1);
        /*
         * PUTを再送せず、旧ID・メタデータ・本文を一度だけ読む
         */
        server.inspect(|requests| {
            assert_eq!(requests.len(), 13);
            assert_eq!(requests[9].method, "PUT");
            assert!(requests[9].target.ends_with("/source"));
            assert_eq!(requests[9].body, source);
            assert!(requests[10..].iter().all(|v| v.method == "GET"));
        });
    }
}

///
/// ZIPの入力順と異なる確定順で作成し、本文bytesをそのまま送信する。
///
/// # 概要
/// 実CLIの全件検証・順序・POST/PUT・Report・ログを一続きで確認する。
///
/// # 注記
/// 子が受信した全本文と要求列を比較し、暗黙の再送や追加HTTPも拒否する。
///
/// # 戻り値
/// なし。順序・本文寿命・正常0・秘匿のいずれかが異なれば失敗する。
///
#[test]
fn zip_creation_keeps_order_exact_bytes_and_clean_report() {
    let (_area, path) = archive(&[("a/child.md", b"child"), ("z.md", b"last"),
        ("a.md", BODY)]);
    let mut replies = Vec::new();
    for _ in 0..3 { replies.extend(creation(204)); }
    let server = Server::new(replies);
    let output = execute(&path, &server, "error", false, None);
    let (stdout, stderr) = text(&output);
    /*
     * 確定順の成功三件と安全な補助ログを照合する
     */
    assert_eq!(output.status.code(), Some(0));
    assert!(stdout.contains("created=3 skipped=0 updated=0 recreated=0"));
    assert!(stdout.contains("warnings=0 failed=0 not_executed=0"));
    assert!(stderr.contains("[INFO] report exit=0"));
    assert!(!stderr.contains("warning:"));
    let pages: Vec<_> = stdout.lines().filter(|v| v.starts_with("page="))
        .collect();
    assert_eq!(pages.len(), 3);
    for (page, expected) in pages.iter().zip(["/fixture/a", "/fixture/z",
        "/fixture/a/child"])
    { assert!(page.starts_with(&format!("page={expected} "))); }
    /*
     * 全PUTを読み切ったbytesとpath照会順を製品入力へ対応付ける
     */
    server.inspect(|requests| {
        /*
         * 完全受信した全要求を三つの確定ページへ対応付ける
         */
        assert_eq!(requests.len(), 12);
        for (group, (path, body)) in requests.chunks_exact(4).zip([
            ("/fixture/a", BODY), ("/fixture/z", &b"last"[..]),
            ("/fixture/a/child", &b"child"[..])])
        {
            let query = url::Url::parse(&format!("http://fixture{}",
                group[0].target)).unwrap();
            assert!(query.query_pairs().any(|(key, value)|
                key == "path" && value == path));
            assert_eq!(group.iter().map(|v| v.method.as_str())
                .collect::<Vec<_>>(), ["GET", "POST", "PUT", "PUT"]);
            assert_eq!(group[3].body, body);
            assert!(group.iter().all(|v| v.authenticated));
            assert!(group[2].lock_auth && group[3].lock_auth);
        }
    });
}

///
/// 既存ページの同一skipとerror拒否を実CLIのmode設定から区別する。
///
/// # 概要
/// update/overwriteは本文完全一致で無変更、errorは本文取得前に停止する。
///
/// # 注記
/// modeごとの要求数とHTTP methodを比較し、隠れた書き込みを検出する。
///
/// # 戻り値
/// なし。mode・終了状態・同一本文の扱いが異なれば失敗する。
///
#[test]
fn identical_existing_pages_skip_or_fail_according_to_cli_mode() {
    let (_area, path) = archive(&[("a.md", BODY)]);
    for mode in ["error", "update", "overwrite"] {
        /*
         * 既存照会後にmodeが必要とする応答だけを用意する
         */
        let replies = if mode == "error" { vec![identity(ID, false)] }
            else { vec![identity(ID, false), metadata(false, false),
                Reply::new(200, BODY)] };
        let server = Server::new(replies);
        let output = execute(&path, &server, mode, false, None);
        let (stdout, stderr) = text(&output);
        let failed = mode == "error";
        assert_eq!(output.status.code(), Some(if failed { 1 } else { 0 }));
        /*
         * 拒否とskipの結果・非変更の要求列を独立に確認する
         */
        if failed {
            assert!(stdout.contains("outcome=Failed"));
            assert!(stderr.contains("category=Conflict"));
        } else {
            assert!(stdout.contains("outcome=SkippedIdentical"));
            assert!(stdout.contains("skipped=1"));
        }
        server.inspect(|requests| {
            assert_eq!(requests.len(), if failed { 1 } else { 3 });
            assert!(requests.iter().all(|v| v.method == "GET"));
        });
    }
}

///
/// 実CLIのupdate/overwrite指定が通常の更新/再作成へ接続される。
///
/// # 概要
/// 再照合前の同一本文と旧IDを保持し、変更操作をmode別に検査する。
///
/// # 注記
/// updateはPUT一件、overwriteはDELETEと新POST/PUT一件を確認する。
///
/// # 戻り値
/// なし。操作の取り違え・重複適用・秘密露出があれば失敗する。
///
#[test]
fn existing_modes_apply_update_and_recreation_once() {
    let (_area, path) = archive(&[("a.md", BODY)]);
    for mode in ["update", "overwrite"] {
        let mut replies = existing(204);
        /*
         * overwriteだけ旧削除の後で新しいdraftを作成する
         */
        if mode == "overwrite" {
            replies.extend([identity(NEW, true),
                Reply::new(204, b"").locked(TOKEN2), Reply::new(204, b"")]);
        }
        let server = Server::new(replies);
        let output = execute(&path, &server, mode, false, None);
        let (stdout, _) = text(&output);
        assert_eq!(output.status.code(), Some(0));
        let outcome = if mode == "update" { "outcome=Updated" }
            else { "outcome=Recreated" };
        assert!(stdout.contains(outcome));
        /*
         * 実送信本文と破壊操作の数をmode別に確認する
         */
        server.inspect(|requests| {
            assert_eq!(requests.len(), if mode == "update" { 10 } else { 13 });
            assert_eq!(requests.iter().filter(|v| v.method == "DELETE")
                .count(), usize::from(mode == "overwrite"));
            let puts: Vec<_> = requests.iter().filter(|v|
                v.method == "PUT" && v.target.ends_with("/source")).collect();
            assert_eq!(puts.len(), 1);
            assert_eq!(puts[0].body, BODY);
        });
    }
}

///
/// 先行成功と403を保持し、後続ページも処理する。
///
/// # 概要
/// 逆順ZIPの親を正常作成し、次の照会を403で拒否し、最後のページを作る。
///
/// # 注記
/// 本文寿命・先行成功・最初の失敗・最後のページの要求順を実子で確認する。
///
/// # 戻り値
/// なし。先行成功を消した場合や三件目へ進まなければ失敗する。
///
#[test]
fn page_forbidden_keeps_prior_success_and_processes_later_page() {
    let (_area, path) = archive(&[("c.md", b"later"), ("b.md", b"failed"),
        ("a.md", BODY)]);
    let mut replies = creation(204);
    replies.push(Reply::new(403, b"{\"reason\":\"raw-private\"}"));
    replies.extend(creation(204));
    let server = Server::new(replies);
    let output = execute(&path, &server, "error", true, None);
    let (stdout, stderr) = text(&output);
    /*
     * 確定成功と失敗を数え、未実行がないことを確認する
     */
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout.contains("created=2"));
    assert!(stdout.contains("warnings=1 failed=1 not_executed=0"));
    assert!(stdout.contains("first_failure=/fixture/b"));
    assert!(stderr.contains("category=Permission"));
    assert_eq!(stderr.matches("warning:").count(), 1);
    server.inspect(|requests| {
        assert_eq!(requests.len(), 9);
        assert_eq!(requests[3].body, BODY);
        assert!(requests[4].target.ends_with("path=%2Ffixture%2Fb"));
        assert!(requests[5].target.ends_with("path=%2Ffixture%2Fc"));
    });
}

///
/// PUT500後に目的状態が確認できても警告付き終了3を維持する。
///
/// # 概要
/// 起動警告と操作警告があっても成功ページを重複計上しない。
///
/// # 注記
/// 起動警告の有無だけを変え、実CLIの警告数・出力先・要求数を照合する。
///
/// # 戻り値
/// なし。警告消失・二重計上・本文再送があれば失敗する。
///
#[test]
fn confirmed_put_warning_combines_with_startup_warning_once() {
    let (_area, path) = archive(&[("a.md", BODY)]);
    for warning in [false, true] {
        let mut replies = creation(500);
        replies.extend([identity(ID, false), metadata(false, false),
            Reply::new(200, BODY)]);
        let server = Server::new(replies);
        let output = execute(&path, &server, "update", warning, None);
        let (stdout, stderr) = text(&output);
        /*
         * 適用一件と独立警告だけを数え、正常0へ補完しない
         */
        assert_eq!(output.status.code(), Some(3));
        assert!(stdout.contains("created=1"));
        assert!(stdout.contains(&format!("warnings={} failed=0 not_executed=0",
            1 + usize::from(warning))));
        assert_eq!(stderr.matches("warning:").count(),
            1 + usize::from(warning));
        assert!(stderr.contains("operation=Put response=Http(500)"));
        assert!(stderr.lines().any(|line| line.contains("role=warning")
            && line.contains("operation: Some(PutSource)")
            && line.contains("kind: Http")
            && line.contains("status: Some(500)")));
        server.inspect(|requests| {
            assert_eq!(requests.len(), 7);
            assert_eq!(requests.iter().filter(|v|
                v.method == "PUT" && v.target.ends_with("/source")).count(), 1);
        });
    }
}

///
/// ページ確定時に警告とエラーを表示し、最終報告に復旧情報を残す。
///
/// # 注記
/// aのPUTを警告付き適用にし、次のbを取得失敗にする。
/// 通常と詳細の両方で診断の重複がないことを確認する。
///
/// # 戻り値
/// なし。警告の表示順、件数、復旧情報が異なる場合は失敗する。
///
#[test]
fn page_diagnostics_are_emitted_once_before_final_report() {
    let (_area, path) = archive(&[("a.md", BODY), ("b.md", b"failed")]);
    for verbose in [false, true] {
        let mut replies = creation(500);
        replies.extend([identity(ID, false), metadata(false, false),
            Reply::new(200, BODY), Reply::new(403, b"{}")]);
        let server = Server::new(replies);
        let output = execute_configured(&path, &server, Some("update"), "",
            verbose, false, None);
        let (stdout, stderr) = text(&output);
        let (warning, failure) = if verbose {
            ("warning: page=/fixture/a operation=Put",
                "error: page=/fixture/b category=Permission")
        } else { ("root/a.md : 警告。", "root/b.md : Wikiがページの照会を拒否") };
        /*
         * 継続警告と主失敗は、それぞれ一度だけ出力する
         */
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(stderr.matches(warning).count(), 1, "{stderr}");
        assert_eq!(stderr.matches(failure).count(), 1, "{stderr}");
        if verbose {
            assert_eq!(stderr.matches("detail: page=/fixture/a role=warning")
                .count(), 1);
            assert_eq!(stderr.matches("detail: page=/fixture/b role=primary")
                .count(), 1);
            let next = "processing: page=/fixture/b event=start";
            assert!(stderr.find(warning).unwrap() < stderr.find(next).unwrap());
            assert!(stdout.contains("warnings=1 failed=1 not_executed=0"));
            assert!(stdout.contains("recovery_state: path=/fixture/b"));
        } else {
            assert!(stdout.is_empty());
            assert!(stderr.find(failure).unwrap()
                < stderr.find("処理結果").unwrap());
        }
    }
}

///
/// 後続HTTP応答を待たずに、通常表示の診断を読めることを確認する。
///
/// # 注記
/// 不正版では次ページの応答を、PUT500では再照合の応答を保留する。
/// 子の標準エラーで対象行を確認したときだけ応答を解放する。
///
/// # 戻り値
/// なし。診断が遅れたり重複したりした場合は失敗する。
///
#[test]
fn live_diagnostics_arrive_before_the_next_http_reply() {
    for mode in ["version_compare", "update"] {
        let (release, notice) = mpsc::channel();
        /*
         * スキップ後のlookup、または不確定PUTの再照合で応答を止める
         */
        let (source, marker, replies): (&[u8], &str, Vec<Reply>) =
            if mode == "version_compare" {
                (b"---\nversion: +1\n---\ninput",
                    "入力の version が不正です",
                    vec![identity(ID, false), metadata(false, false),
                        Reply::new(200, b"---\nversion: 1\n---\nwiki"),
                        Reply::new(403, b"{}").wait_for_notice(notice)])
            } else {
                let mut replies = creation(500);
                replies.extend([identity(ID, false).wait_for_notice(notice),
                    metadata(false, false), Reply::new(200, BODY),
                    Reply::new(403, b"{}")]);
                (BODY, "/fixture/a : 操作の応答に異常がありました（HTTP 500）。Wikiの状態を再確認します。",
                    replies)
            };
        let (_archive, path) = archive(&[("a.md", source), ("b.md", b"next")]);
        let server = Server::new(replies);
        let (_config, mut command) = configured_command(&path, &server,
            Some(mode), "", false);
        let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped())
            .spawn().unwrap();
        let mut reader = BufReader::new(child.stderr.take().unwrap());
        let mut stderr = String::new();
        /*
         * 応答の待機が切れる前に診断を受け取ったことを送信成否で確認する
         */
        let mut line = String::new();
        let mut released = false;
        while reader.read_line(&mut line).unwrap() != 0 {
            stderr.push_str(&line);
            if line.contains(marker) {
                released = release.send(()).is_ok();
                break;
            }
            line.clear();
        }
        drop(release);
        reader.read_to_string(&mut stderr).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(released, "{mode}: {stderr}");
        assert_eq!(stderr.matches(marker).count(), 1, "{stderr}");
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(output.stdout.is_empty());
    }
}

///
/// DELETE500の先行警告は再作成POST403で失敗しても表示する。
///
/// # 概要
/// 実CLIのoverwriteから条件付き再作成と失敗報告までを接続する。
///
/// # 注記
/// 起動警告＋DELETE警告、旧ID/revision/削除確認、後続未実行を照合する。
///
/// # 戻り値
/// なし。先行警告・復旧事実の消失や追加操作があれば失敗する。
///
#[test]
fn deletion_warning_survives_recreation_failure_in_cli() {
    let (_area, path) = archive(&[("b.md", b"later"), ("a.md", BODY)]);
    let mut replies = existing(500);
    replies.extend([metadata(true, false), Reply::new(404, b"{}"),
        Reply::new(403, b"{\"reason\":\"raw-private\"}")]);
    replies.extend(creation(204));
    let server = Server::new(replies);
    let output = execute(&path, &server, "overwrite", true, None);
    let (stdout, stderr) = text(&output);
    /*
     * 成功件数へ加算せず先行警告と新POST主失敗を表示する
     */
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout.contains("completed=1"));
    assert!(stdout.contains("warnings=2 failed=1 not_executed=0"));
    for fact in [ID, "revision=Some(7)", "old_delete_confirmed=true"] {
        assert!(stdout.contains(fact));
    }
    assert_eq!(stderr.matches("warning:").count(), 2);
    assert!(stderr.contains("operation=Delete response=Http(500)"));
    assert!(stderr.lines().any(|line| line.contains("role=warning")
        && line.contains("operation: Some(DeletePage)")
        && line.contains("kind: Http")
        && line.contains("status: Some(500)")));
    assert!(stderr.contains("category=Permission stage=CreateDraft"));
    server.inspect(|requests| {
        assert_eq!(requests.len(), 17);
        assert_eq!(requests.iter().filter(|v| v.method == "DELETE").count(), 1);
        assert_eq!(requests.iter().filter(|v| v.method == "POST"
            && v.target.starts_with("/api/pages?")).count(), 2);
        assert_eq!(requests.iter().filter(|v| v.method == "POST"
            && v.target.ends_with("/lock")).count(), 1);
        assert_eq!(requests.iter().filter(|v|
            v.target.ends_with("/source") && v.method == "PUT").count(), 1);
    });
}

///
/// 再作成PUTの目的状態を確認しても実CLIの安全停止を維持する。
///
/// # 概要
/// 先行通常成功とDELETE/PUTの累積警告を保ち、最終ページでも終了1にする。
///
/// # 注記
/// 後続有無だけを変え、failed0/警告3/復旧事実と追加HTTPなしを確認する。
///
/// # 戻り値
/// なし。main接続で安全停止を失ったり再送/後続実行すれば失敗する。
///
#[test]
fn confirmed_recreation_stops_cli_with_prior_success_and_ordered_warnings() {
    for later in [false, true] {
        /*
         * 先行作成と旧DELETE500→新PUT500の目的確認を一計画へ通す
         */
        let mut entries = vec![("a.md", BODY), ("0.md", BODY)];
        if later { entries.push(("b.md", b"later")); }
        let (_area, path) = archive(&entries);
        let mut replies = creation(204);
        replies[1] = identity(PRIOR, true);
        replies.extend(existing(500));
        replies.extend([metadata(true, false), Reply::new(404, b"{}"),
            identity(NEW, true), Reply::new(204, b"").locked(TOKEN2),
            Reply::new(500, b"{}"), identity(NEW, false),
            metadata(false, false), Reply::new(200, BODY)]);
        let server = Server::new(replies);
        let output = execute(&path, &server, "overwrite", true, None);
        let (stdout, stderr) = text(&output);
        /*
         * 適用結果・独立安全停止・発生順の二操作警告を保持する
         */
        assert_eq!(output.status.code(), Some(1));
        assert!(stdout.contains("created=1 skipped=0 updated=0 recreated=1"));
        assert!(stdout.contains(&format!(
            "warnings=3 failed=0 not_executed={}", usize::from(later))));
        assert!(stdout.contains(
            "outcome=AppliedWithWarning { action: Recreate"));
        assert!(stdout.lines().any(|line| line.starts_with("page=/fixture/0 ")
            && line.contains("outcome=Created")));
        assert!(!stdout.contains("first_failure="));
        for fact in [ID, NEW, "revision=Some(7)", "old_delete_confirmed=true",
            "stop=Some(RecreationUncertain)"]
        { assert!(stdout.contains(fact)); }
        assert!(stderr.contains("safety_stop=RecreationUncertain"));
        assert_eq!(stderr.matches("warning:").count(), 3);
        let delete = stderr.find("operation=Delete response=Http(500)")
            .unwrap();
        let put = stderr.find("operation=Put response=Http(500)").unwrap();
        assert!(delete < put);
        assert_eq!(stderr.lines().filter(|line| line.contains("role=warning")
            && line.contains("kind: Http")
            && line.contains("status: Some(500)")).count(), 2);
        /*
         * 旧再送・自動回収・未実行ページへの要求を全列で拒否する
         */
        server.inspect(|requests| {
            /*
             * 旧IDだけの削除と先行/新IDへの本文PUTを一度ずつ確認する
             */
            assert_eq!(requests.len(), 22);
            assert_eq!(requests.iter().filter(|v| v.method == "DELETE")
                .count(), 1);
            assert!(requests.iter().filter(|v| v.method == "DELETE")
                .all(|v| v.target == format!("/api/pages/{ID}")));
            assert_eq!(requests.iter().filter(|v| v.method == "POST"
                && v.target.starts_with("/api/pages?")).count(), 2);
            let puts: Vec<_> = requests.iter().filter(|v|
                v.method == "PUT" && v.target.ends_with("/source")).collect();
            assert_eq!(puts.len(), 2);
            assert_eq!(puts[0].target, format!("/api/pages/{PRIOR}/source"));
            assert_eq!(puts[1].target, format!("/api/pages/{NEW}/source"));
            assert!(puts.iter().all(|v| v.body == BODY));
            assert!(!requests.iter().any(|v|
                v.target.contains("path=%2Ffixture%2Fb")));
        });
    }
}

///
/// 一時Git repositoryを実CLIの正常投入まで通す。
///
/// # 概要
/// Gitはfixture作成にだけ使い、製品取得はgixのcommitted mainを通す。
///
/// # 注記
/// ZIPだけの接続試験と区別してLocalGit参照と全PUT bytesを確認する。
///
/// # 戻り値
/// なし。Git取得・本文寿命・CLI結果が異なれば失敗する。
///
#[test]
fn local_git_creation_reaches_normal_cli_execution() {
    let area = tempfile::tempdir().unwrap();
    fs::create_dir(area.path().join("root")).unwrap();
    fs::write(area.path().join("root/a.md"), BODY).unwrap();
    /*
     * 外部設定・hooksを無効にしたローカルfixtureだけを作る
     */
    for args in [vec!["init", "-q", "-b", "main"], vec!["add", "."],
        vec!["commit", "-qm", "fixture"]]
    {
        let status = Command::new("git").current_dir(area.path())
            .args(["-c", "core.hooksPath=/dev/null"]).args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .env_remove("GIT_DIR").env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR").env_remove("GIT_INDEX_FILE")
            .stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
        assert!(status.success());
    }
    /*
     * 子の製品dispatchから正常作成しsource参照とbytesを確認する
     */
    let server = Server::new(creation(204));
    let output = execute(area.path(), &server, "error", false, None);
    let (stdout, _) = text(&output);
    assert_eq!(output.status.code(), Some(0));
    assert!(stdout.contains("page=/fixture/a source=LocalGit:root/a.md"));
    server.inspect(|requests| {
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[3].body, BODY);
    });
}

///
/// 適用完了後のstdout/stderr表示失敗も終了1へ反映する。
///
/// # 概要
/// Linuxの失敗する出力先を子へ渡し、製品に試験用経路を加えず再現する。
///
/// # 注記
/// 警告付き作成が完了しても、最終表示失敗を終了3より優先する。
///
/// # 戻り値
/// なし。表示I/O失敗が正常/警告終了になれば失敗する。
///
#[cfg(target_os = "linux")]
#[test]
fn output_failure_overrides_successful_application_and_warnings() {
    let (_area, path) = archive(&[("a.md", BODY)]);
    for destination in ["stdout", "stderr"] {
        let server = Server::new(creation(204));
        let output = execute(&path, &server, "error", true, Some(destination));
        assert_eq!(output.status.code(), Some(1));
        text(&output);
        server.inspect(|requests| {
            assert_eq!(requests.len(), 4);
            assert_eq!(requests[3].body, BODY);
        });
    }
    /*
     * help/versionもpanicではなく表示失敗1とし、ログを開始しない
     */
    for option in ["--help", "-v"] {
        let output = Command::new(env!("CARGO_BIN_EXE_luwiki-injector"))
            .arg(option).stdin(Stdio::null())
            .stdout(Stdio::from(File::create("/dev/full").unwrap()))
            .output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stderr.is_empty());
    }
}

///
/// 認証確認に失敗した実行ではページを開始しない。
/// # 注記
/// 認証拒否、read不足、不正な成功応答、通信断を通常と詳細で照合する。
/// # 戻り値
/// なし。
///
#[test]
fn auth_preflight_failure_stops_before_any_page() {
    let (_area, path) = archive(&[("a.md", BODY)]);
    for verbose in [false, true] {
        for case in 0..5 {
            let (reply, message) = match case {
                0 => (Reply::new(401, b"{}"), "認証に失敗しました"),
                1 => (Reply::new(403, b"{}"), "read スコープ"),
                2 => (Reply::new(200, b"hello!"), "不正な応答"),
                3 => (Reply::disconnect(), "通信に失敗"),
                _ => (Reply::new(200, b"hello").truncated(), "認証を確認できません"),
            };
            let server = Server::scripted(vec![reply]);
            let output = execute_configured(&path, &server, Some("error"),
                "", verbose, false, None);
            let (stdout, stderr) = text(&output);
            assert_eq!(output.status.code(), Some(1));
            assert!(stderr.contains(message), "{stderr}");
            assert!(!stderr.contains("/fixture/a"), "{stderr}");
            assert!(!stdout.contains("/fixture/a"), "{stdout}");
            server.inspect_all(|requests| {
                assert_eq!(requests.len(), 1);
                assert_eq!(requests[0].target, "/api/hello");
                assert!(requests[0].authenticated);
            });
        }
    }
}

///
/// 事前確認成功後に初めてページ照会を送る。
/// # 注記
/// 実CLIの初回HTTPと次のページ照会の順序を模擬Wikiで確認する。
/// # 戻り値
/// なし。
///
#[test]
fn auth_preflight_precedes_page_lookup() {
    let (_area, path) = archive(&[("a.md", BODY)]);
    let server = Server::new(creation(204));
    let output = execute(&path, &server, "error", false, None);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    server.inspect_all(|requests| {
        assert_eq!(requests.len(), 5);
        assert_eq!(requests[0].target, "/api/hello");
        assert!(requests[0].authenticated);
        assert!(requests[1].target.starts_with("/api/pages/id?"));
    });
}

///
/// Basic認証の403をBearerのスコープ不足と区別する。
/// # 注記
/// 合成のBasic認証に限り受ける模擬Wikiで拒否と正常を照合する。
/// # 戻り値
/// なし。
///
#[test]
fn auth_preflight_uses_basic_credentials() {
    let (_area, path) = archive(&[("a.md", BODY)]);
    for denied in [false, true] {
        let authorization = "Basic ZHVtbXk6c2VjcmV0".parse().unwrap();
        let server = if denied { Server::scripted(vec![Reply::new(403, b"{}")]) }
            else { Server::with_auth(creation(204), authorization) };
        let (area, mut command) = configured_command(&path, &server,
            Some("error"), "", true);
        fs::write(area.path().join("config.toml"),
            "[server]\nuser='dummy'\npassword='secret'\n").unwrap();
        let output = command.output().unwrap();
        let (_, stderr) = text(&output);
        assert_eq!(output.status.code(), Some(i32::from(denied)), "{stderr}");
        assert!(!stderr.contains("read スコープ"), "{stderr}");
        server.inspect_all(|requests| {
            assert_eq!(requests[0].target, "/api/hello");
            if denied { assert_eq!(requests.len(), 1); }
            else { assert!(requests[0].authenticated); }
        });
    }
}

///
/// 完全な403を個別に数え、認証失敗や応答形式異常で停止する。
/// # 注記
/// 2ページを拒否し、3ページ目で別の条件を返して次が未実行になる。
/// # 戻り値
/// なし。
///
#[test]
fn page_forbidden_continues_until_auth_or_protocol_failure() {
    let (_area, path) = archive(&[("a.md", BODY), ("b.md", BODY),
        ("c.md", BODY), ("d.md", BODY)]);
    for stop in [Reply::new(401, b"{}"), Reply::new(403, b"incomplete"),
        Reply::new(403, b"{}").truncated()]
    {
        let server = Server::new(vec![Reply::new(403, b"{}"),
            Reply::new(403, b"{}"), stop]);
        let output = execute(&path, &server, "error", false, None);
        let (stdout, stderr) = text(&output);
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(stdout.contains("failed=3 not_executed=1"), "{stdout}");
        assert!(stdout.contains("first_failure=/fixture/a"), "{stdout}");
        server.inspect(|requests| {
            assert_eq!(requests.len(), 3);
            assert!(requests[2].target.ends_with("path=%2Ffixture%2Fc"));
        });
    }
}

///
/// 登録PUTの403で新IDを保持し、対象の次だけを実行する。
/// # 注記
/// 新規作成結果に続くPUT拒否と後続ページの正常作成を照合する。
/// # 戻り値
/// なし。
///
#[test]
fn put_forbidden_preserves_recovery_and_continues() {
    let (_area, path) = archive(&[("a.md", BODY), ("b.md", BODY)]);
    for verbose in [false, true] {
        let mut replies = creation(403);
        replies.extend(creation(204));
        let server = Server::new(replies);
        let output = execute_configured(&path, &server, Some("error"), "",
            verbose, false, None);
        let (stdout, stderr) = text(&output);
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains("root/a.md : Wikiが本文の更新を拒否しました"));
        assert!(stderr.contains("update スコープ"));
        assert!(stderr.contains("本文の反映とロックの解除は確認できていません"));
        if verbose {
            assert!(stdout.contains("root/a.md : Wikiが本文の更新を拒否しました"));
            assert!(stdout.contains("root/b.md : 作成しました"));
        } else {
            assert!(stdout.is_empty());
            assert_eq!(stderr.matches("Wikiが本文の更新を拒否").count(), 1);
            assert!(stderr.contains("適用1件、スキップ0件、失敗1件、未実行0件"));
            assert!(!stderr.contains("outcome="));
        }
        assert!(stdout.contains(ID) || stderr.contains(ID));
        server.inspect(|requests| {
            assert_eq!(requests.len(), 8);
            assert_eq!(requests[3].method, "PUT");
            assert!(requests[4].target.ends_with("path=%2Ffixture%2Fb"));
            assert!(!requests.iter().any(|request| request.method == "DELETE"));
        });
    }
}

///
/// 補助操作の403は主操作の判定に従う。
/// # 注記
/// 主操作の拒否に続く解除403と、応答喪失に続く再照合403を比較する。
/// # 戻り値
/// なし。
///
#[test]
fn auxiliary_forbidden_preserves_primary_disposition() {
    let (_area, path) = archive(&[("a.md", BODY), ("b.md", BODY)]);
    let mut refused = existing(204);
    refused.truncate(7);
    refused.extend([Reply::new(403, b"{}"), Reply::new(403, b"{}")]);
    refused.extend(creation(204));
    let server = Server::new(refused);
    let output = execute(&path, &server, "update", false, None);
    let (stdout, stderr) = text(&output);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stdout.contains("created=1") && stdout.contains("failed=1 not_executed=0"));
    assert!(stderr.contains("本文の取得を拒否"));
    assert!(stderr.contains("ロックの解除を拒否"), "{stderr}");
    server.inspect(|requests| {
        assert_eq!(requests[8].method, "DELETE");
        assert!(requests[8].target.ends_with("/lock"));
        assert!(requests[9].target.ends_with("path=%2Ffixture%2Fb"));
    });

    let mut lost = creation(204);
    lost[3] = Reply::disconnect();
    lost.push(Reply::new(403, b"{}"));
    let server = Server::new(lost);
    let output = execute(&path, &server, "update", false, None);
    let (stdout, stderr) = text(&output);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stdout.contains("failed=1 not_executed=1"), "{stdout}");
    assert!(stderr.contains("適用されたか確認できません"), "{stderr}");
    server.inspect(|requests| {
        assert_eq!(requests.len(), 5);
        assert!(requests.iter().all(|request| !request.target.ends_with("path=%2Ffixture%2Fb")));
    });
}
