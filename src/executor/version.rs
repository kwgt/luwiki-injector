/*
 * Page injector for kwgt/luwiki
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */

//!
//! 既存ページに対する初回の版比較と更新可否の判定
//!

use std::cmp::Ordering;
use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;

use serde::Deserialize;
use serde_yaml_ng::Value;

use crate::projection::ProjectionPlan;
use crate::report::VersionSkipReason;
use crate::report::types::ProcessingStage;
use crate::source::StopContext;
use crate::wiki_client::ReceivedBody;

use super::compare::{blocking, check};
use super::types::{ExecutorFailure, LocalFailure, LocalKind};

const STAGE: ProcessingStage = ProcessingStage::ReadExisting;
// 走査と停止確認の作業単位。本文と版の長さは制限しない。
const CHUNK: usize = 16 * 1024;

///
/// 既存ページの初回判定。
///
#[derive(Debug, PartialEq, Eq)]
pub(super) enum VersionDecision {
    /// ロック後の再照合を経て更新する。
    Update,
    /// 理由を表示して後続ページを処理する。
    Skip(VersionSkipReason),
}

///
/// 比較用の版情報。生の値を診断情報へ渡さない。
///
#[derive(PartialEq, Eq)]
enum Version {
    /// front matter またはトップレベルのキーが存在しない。
    Missing,
    /// 版指定として不正な値。
    Invalid,
    /// トップレベルのキーが重複している。
    Duplicate,
    /// 区切り、構文、ルートの型が不正。
    Malformed,
    /// 十進数字のパートから成る検証済みの値。
    Valid(String),
}

///
/// 検証済み入力の版と既存ページの版を比較する。
///
/// # 概要
/// 読み取り専用の両本文を worker の終了まで保有する。更新候補の
/// 判定後もロック取得後の本文照合に使う事前の受信領域を返す。
///
/// # 引数
/// * `plan` - 入力本文を所有する確定計画
/// * `index` - 計画内の位置
/// * `body` - 既存ページの受信済み本文
/// * `stop` - 実行全体の期限と取消
///
/// # 戻り値
/// 判定結果と事前本文、または停止・局所失敗
///
pub(super) async fn compare_versions(plan: Arc<ProjectionPlan>, index: usize,
    body: ReceivedBody, stop: StopContext)
    -> Result<(VersionDecision, ReceivedBody), ExecutorFailure>
{
    blocking(stop, STAGE, move |stop| {
        /*
         * ソースの版だけで結果が確定する場合は Wiki 側の解析を省く
         */
        let page = plan.pages().get(index).ok_or_else(||
            ExecutorFailure::local(LocalKind::PlanPosition, STAGE))?;
        let input = plan.open_body(index).map_err(|_|
            ExecutorFailure::local(LocalKind::PlanOpen, STAGE))?;
        let source = read_version(input, page.byte_len(), &stop)?;
        let decision = match source {
            Version::Missing => VersionDecision::Skip(
                VersionSkipReason::SourceMissing),
            Version::Invalid => VersionDecision::Skip(
                VersionSkipReason::SourceInvalid),
            Version::Duplicate => VersionDecision::Skip(
                VersionSkipReason::SourceDuplicate),
            Version::Malformed => VersionDecision::Skip(
                VersionSkipReason::SourceMalformed),
            Version::Valid(value) => {
                /*
                 * 初回受信した本文を、再照合とは独立に開く
                 */
                let file = body.open().map_err(|cause| ExecutorFailure::Local(
                    LocalFailure::received_open(cause, STAGE)))?;
                let wiki = read_version(file, body.byte_len(), &stop)?;
                decide(&value, wiki)
            }
        };
        Ok((decision, body))
    }).await
}

///
/// 有効なソースと既存ページの版から更新可否を決める。
///
/// # 引数
/// * `source` - 検証済み入力版
/// * `wiki` - 既存ページの版情報
///
/// # 戻り値
/// 更新候補またはスキップ理由
///
fn decide(source: &str, wiki: Version) -> VersionDecision {
    use VersionDecision::{Skip, Update};
    use VersionSkipReason as Reason;

    match wiki {
        Version::Missing => Update,
        Version::Invalid => Skip(Reason::WikiInvalid),
        Version::Duplicate => Skip(Reason::WikiDuplicate),
        Version::Malformed => Skip(Reason::WikiMalformed),
        Version::Valid(value) => match compare_parts(source, &value) {
            Ordering::Greater => Update,
            Ordering::Equal => Skip(Reason::Equal),
            Ordering::Less => Skip(Reason::SourceOlder),
        },
    }
}

///
/// 十進数字列の先頭ゼロを除き、桁数と同桁の辞書順で比較する。
///
/// # 引数
/// * `left` - 検証済み入力版
/// * `right` - 検証済み既存版
///
/// # 戻り値
/// 不足パートをゼロとした入力版の大小
///
fn compare_parts(left: &str, right: &str) -> Ordering {
    let mut left = left.split('.');
    let mut right = right.split('.');
    loop {
        let parts = (left.next(), right.next());
        if parts == (None, None) {
            return Ordering::Equal;
        }
        let a = parts.0.unwrap_or_default().trim_start_matches('0');
        let b = parts.1.unwrap_or_default().trim_start_matches('0');
        let order = a.len().cmp(&b.len()).then_with(|| a.cmp(b));
        if order != Ordering::Equal {
            return order;
        }
    }
}

///
/// LuWiki の開始行と終了行で囲まれた YAML を解析する。
///
/// # 概要
/// 開始行があっても終了行がない場合に本文全体を収集しないよう、
/// 範囲を確定後に YAML 部分だけを読み直す。
///
/// # 引数
/// * `input` - 検証済み本文の先頭にある読取ハンドル
/// * `length` - 検証時の本文サイズ（バイト）
/// * `stop` - 共有する停止境界
///
/// # 戻り値
/// 版情報、または停止・読込失敗
///
fn read_version(mut input: impl Read + Seek, length: u64, stop: &StopContext)
    -> Result<Version, ExecutorFailure>
{
    /*
     * 先頭の区切りは LF、CRLF または単独の EOF のみ
     */
    check(stop, STAGE)?;
    let io = |_| ExecutorFailure::local(LocalKind::CompareIo, STAGE);
    let mut prefix = [0; 5];
    let count = length.min(prefix.len() as u64) as usize;
    input.read_exact(&mut prefix[..count]).map_err(io)?;
    let start = match &prefix[..count] {
        b"---" => return Ok(Version::Malformed),
        [b'-', b'-', b'-', b'\n', ..] => 4,
        b"---\r\n" => 5,
        _ => return Ok(Version::Missing),
    };
    input.seek(SeekFrom::Start(start)).map_err(io)?;
    let Some(size) = yaml_size(&mut input, length - start, stop)? else {
        return Ok(Version::Malformed);
    };

    /*
     * 確定範囲だけを読み込み、途中 EOF と停止を操作失敗にする
     */
    input.seek(SeekFrom::Start(start)).map_err(io)?;
    let size = usize::try_from(size).map_err(|_|
        ExecutorFailure::local(LocalKind::CompareIo, STAGE))?;
    let mut yaml = vec![0; size];
    for chunk in yaml.chunks_mut(CHUNK) {
        check(stop, STAGE)?;
        input.read_exact(chunk).map_err(io)?;
    }
    let text = std::str::from_utf8(&yaml).map_err(|_|
        ExecutorFailure::local(LocalKind::CompareIo, STAGE))?;
    parse_version(text, stop)
}

///
/// 固定量ずつ読み取り、LuWiki と同じ終了行を探す。
///
/// # 概要
/// 行頭のハイフン数を保持し、三つの後に続く CR を許す。
/// 終了行の末尾改行は省略できる。
///
/// # 引数
/// * `input` - 開始行の直後にある読取ハンドル
/// * `remaining` - 残りの本文サイズ（バイト）
/// * `stop` - 共有する停止境界
///
/// # 戻り値
/// YAML 部分のサイズ（バイト）、未閉鎖なら None、または停止・読込失敗
///
fn yaml_size(input: &mut impl Read, remaining: u64, stop: &StopContext)
    -> Result<Option<u64>, ExecutorFailure>
{
    let mut buffer = [0; CHUNK];
    let mut offset = 0;
    let mut line_start = 0;
    let mut dashes = Some(0);
    /*
     * 行の長さに依存せず区切り候補だけを追跡する
     */
    while offset < remaining {
        check(stop, STAGE)?;
        let count = (remaining - offset).min(CHUNK as u64) as usize;
        input.read_exact(&mut buffer[..count]).map_err(|_|
            ExecutorFailure::local(LocalKind::CompareIo, STAGE))?;
        for &byte in &buffer[..count] {
            offset += 1;
            match (byte, dashes) {
                (b'\n', Some(3)) => return Ok(Some(line_start)),
                (b'\n', _) => {
                    line_start = offset;
                    dashes = Some(0);
                }
                (b'-', Some(n)) if n < 3 => dashes = Some(n + 1),
                (b'\r', Some(3)) => {}
                _ => dashes = None,
            }
        }
    }
    Ok((dashes == Some(3)).then_some(line_start))
}

///
/// YAMLで数値に解決された版を変換前の文字列として読み直す。
///
#[derive(Deserialize)]
struct VersionText {
    /// トップレベルの版の文字列表記。
    version: String,
}

///
/// 版の文字列表記が十進数字のパートだけから成るかを確認する。
/// # 引数
/// * `value` - YAMLから読み込んだ版の文字列表記
/// # 戻り値
/// 比較可能な版、または不正値。
///
fn validate_version(value: String) -> Version {
    if value.split('.').all(|part| !part.is_empty()
        && part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        Version::Valid(value)
    } else {
        Version::Invalid
    }
}

///
/// LuWikiと同じYAMLクレートで文書を読み込み、トップレベルの版を得る。
/// # 概要
/// 数値に解決された版だけは文字列として再取得し、1.10 などの表記を
/// 浮動小数点変換で失わず比較に使う。
/// # 引数
/// * `yaml` - 終了区切りまでの検証済み UTF-8
/// * `stop` - 共有する停止境界
/// # 戻り値
/// 版情報、または期限・取消。
///
fn parse_version(yaml: &str, stop: &StopContext)
    -> Result<Version, ExecutorFailure>
{
    /*
     * 文書全体の構文、タグ解決、キーの一意性は既存クレートに任せる
     */
    check(stop, STAGE)?;
    let parsed = serde_yaml_ng::from_str::<Value>(yaml);
    check(stop, STAGE)?;
    let mut mapping = match parsed {
        Ok(Value::Mapping(mapping)) => mapping,
        Ok(_) => return Ok(Version::Malformed),
        Err(error) => return Ok(classify_yaml_error(&error)),
    };
    let Some(value) = mapping.remove("version") else {
        return Ok(Version::Missing);
    };

    /*
     * 数値表現は変換済みの値を文字列化せず、元のスカラーを読む
     */
    match value {
        Value::String(value) => Ok(validate_version(value)),
        Value::Number(_) => {
            drop(mapping);
            check(stop, STAGE)?;
            let parsed = serde_yaml_ng::from_str::<VersionText>(yaml);
            check(stop, STAGE)?;
            Ok(match parsed {
                Ok(value) => validate_version(value.version),
                Err(error) => classify_yaml_error(&error),
            })
        }
        _ => Ok(Version::Invalid),
    }
}

///
/// YAMLクレートのエラーを、外部に出せる固定の分類に写す。
/// # 引数
/// * `error` - YAML文書の変換エラー
/// # 戻り値
/// トップレベルの版の重複・不正値、または解析不能。
///
fn classify_yaml_error(error: &serde_yaml_ng::Error) -> Version {
    // エラー原文には入力が含まれ得るため、ここでの分類にだけ使う。
    let message = error.to_string();
    if message.strip_prefix(r#"duplicate entry with key "version""#)
        .is_some_and(|tail| tail.is_empty() || tail.starts_with(" at line "))
    {
        Version::Duplicate
    } else if message.starts_with("version: invalid value: ") {
        Version::Invalid
    } else {
        Version::Malformed
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use crate::executor::tests::stop;

    use super::*;

    ///
    /// 読み取りハンドル経由で Markdown の版を検査する。
    ///
    /// # 引数
    /// * `text` - 試験用の Markdown
    ///
    /// # 戻り値
    /// 版情報。局所失敗なら試験を失敗させる。
    ///
    fn extract(text: &str) -> Version {
        read_version(Cursor::new(text), text.len() as u64, &stop()).unwrap()
    }

    ///
    /// 開始と終了の区切り規則および末尾の構文検査を確認する。
    ///
    /// # 注記
    /// CRLF、終了後の本文、未閉鎖、重複、入れ子、構文不正を照合する。
    ///
    /// # 戻り値
    /// なし。誤判定した場合は試験を失敗させる。
    ///
    #[test]
    fn delimiters_and_document_structure() {
        assert!(extract("---\r\nversion: 01\r\n---")
            == Version::Valid("01".into()));
        assert!(extract("\u{feff}---\nversion: 2\n---") == Version::Missing);
        assert!(extract("本文\n---\nversion: 2\n---") == Version::Missing);
        assert!(extract("---\nother: {version: 1}\n---\nversion: 2")
            == Version::Missing);
        assert!(extract("---\nversion: 2\n") == Version::Malformed);
        assert!(extract("---\nversion: 2\nother: [\n---")
            == Version::Malformed);
        assert!(extract("---\n[version, 2]\n---") == Version::Malformed);
        assert!(extract("---\nversion: 2\n'version': 2\n---")
            == Version::Duplicate);
        assert!(extract("---\nversion: 2\nother: 1\nother: 2\n---")
            == Version::Malformed);
        assert!(extract("---\nversion: 2\nother: {version: 1, version: 2}\n---")
            == Version::Malformed);
        assert!(extract("---\n!!str version: 01\n---")
            == Version::Valid("01".into()));
        assert!(extract("---\n!custom version: 01\n---") == Version::Missing);
        assert!(extract("---\n{a: [{version: 2}], version: '1.2'}\n---")
            == Version::Valid("1.2".into()));
    }

    ///
    /// YAMLの表記を解決し、版の十進表記を保持できることを確認する。
    ///
    /// # 注記
    /// 引用符、明示タグ、ブロックスカラー、エイリアスから値を取得する。
    ///
    /// # 戻り値
    /// なし。不正な版を受理した場合は試験を失敗させる。
    ///
    #[test]
    fn values_and_styles() {
        assert!(extract("---\nversion: \"1.10\"\n---")
            == Version::Valid("1.10".into()));
        assert!(extract("---\nversion: !!str '1.10'\n---")
            == Version::Valid("1.10".into()));
        assert!(extract("---\nversion: !!int \"1\"\n---")
            == Version::Valid("1".into()));
        assert!(extract("---\nversion: !!str 01\n---")
            == Version::Valid("01".into()));
        assert!(extract("---\nversion: !!float 1.10\n---")
            == Version::Valid("1.10".into()));
        assert!(extract("---\nversion: |-\n  1.0.0\n---")
            == Version::Valid("1.0.0".into()));
        assert!(extract("---\nbase: &v 1.10\nversion: *v\n---")
            == Version::Valid("1.10".into()));
        assert!(extract("---\nkey: &k version\n? *k\n: 2.0.0\n---")
            == Version::Valid("2.0.0".into()));
        assert!(extract("---\nkey: &k version\n? *k\n: 2\nversion: 1\n---")
            == Version::Duplicate);
        for value in ["0.0.0", "1.10", "1.2.3", "01.00"] {
            assert!(extract(&format!("---\nversion: {value}\n---"))
                == Version::Valid(value.into()), "{value}");
        }
        assert!(extract("---\nversion: !!str 0.0.0\n---")
            == Version::Valid("0.0.0".into()));
        for value in ["+1", "-1", "0x10", "null", "''", "1..2", "1.", ".1",
            "'1..2'", "'1.'", "'.1'", "[2]", "{x: 1}", "!custom '0010'",
            "!!bool '1'", "!!int '01'", "!!int 1.2"]
        {
            assert!(extract(&format!("---\nversion: {value}\n---"))
                == Version::Invalid, "{value}");
        }
        let long_version = "9".repeat(400);
        let markdown = format!("---\nversion: {long_version}\n---");
        assert!(extract(&markdown) == Version::Valid(long_version));
    }

    ///
    /// 上位パート優先、ゼロ補完、桁数の異なる十進数字の大小を確かめる。
    ///
    /// # 注記
    /// 固定幅整数に収まらない値を含めて比較する。
    ///
    /// # 戻り値
    /// なし。大小が異なる場合は試験を失敗させる。
    ///
    #[test]
    fn numeric_parts_and_padding() {
        assert_eq!(compare_parts("01", "1.0.0"), Ordering::Equal);
        assert_eq!(compare_parts("1.2", "1.2.0.1"), Ordering::Less);
        assert_eq!(compare_parts("1.10", "1.2"), Ordering::Greater);
        assert_eq!(compare_parts("2.0", "1.999"), Ordering::Greater);
        assert_eq!(compare_parts(&"8".repeat(64), &"9".repeat(63)),
            Ordering::Greater);
    }

    ///
    /// 読込・解析中の停止を版によるスキップと区別する。
    ///
    /// # 注記
    /// 取消済みの停止境界と実量より長い保管サイズで失敗を確認する。
    ///
    /// # 戻り値
    /// なし。結果が成功として扱われたら試験を失敗させる。
    ///
    #[test]
    fn cancellation_and_local_io_failures() {
        let cancelled = stop();
        cancelled.cancel();
        assert!(parse_version("version: 1", &cancelled).is_err());
        assert!(read_version(Cursor::new("---\n"), 50, &stop()).is_err());
    }
}
