/*
 * Page injector for kwgt/luwiki
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */

//!
//! Wikiの追加信頼ルートを設定解決時に読み込む。
//!

use std::fs;
use std::path::Path;

use rustls::pki_types::{CertificateDer, pem::PemObject};
use rustls::RootCertStore;
use url::Url;

use crate::cmd_args::UnresolvedRunConfig;

use super::ValidationError;

const BEGIN: &[u8] = b"-----BEGIN CERTIFICATE-----";
const END: &[u8] = b"-----END CERTIFICATE-----";

///
/// 採用された証明書束だけを一度読み込む。
/// # 概要
/// 優先順位で選び、設定ファイル由来のパスだけを設定ディレクトリに結合する。
/// # 引数
/// * `input` - 入力元ごとの候補
/// * `target` - 検証済みWiki接続先
/// # 戻り値
/// 検証済みのDER証明書。指定がなければ空のリスト。
///
pub(super) fn resolve(input: &UnresolvedRunConfig, target: &Url)
    -> Result<Vec<CertificateDer<'static>>, ValidationError>
{
    /*
     * 採用元と相対パスの基準を決める
     */
    let (name, path, base) = if let Some(path) =
        input.cli.wiki_cert_bundle.as_deref()
    {
        ("--wiki-cert-bundle", path, None)
    } else if let Some(path) = input.environment.cert_bundle.as_deref() {
        ("LUWIKI_CERT_BUNDLE", path, None)
    } else if let Some(value) = input.config.values.server.as_ref()
        .and_then(|server| server.cert_bundle.as_deref())
    {
        ("[server].cert_bundle", Path::new(value), input.config.path.parent())
    } else {
        return Ok(Vec::new());
    };

    /*
     * HTTPSと採用パスを検証してから証明書束を読み込む
     */
    let fail = |reason| ValidationError::CertBundle(name, reason);
    if target.scheme() != "https" {
        return Err(fail(
            "送信先 Wiki の証明書ファイルを指定するには HTTPS が必要です",
        ));
    }
    if path.as_os_str().is_empty() {
        return Err(fail("証明書ファイルの指定が空です"));
    }
    let resolved = base.map(|dir| dir.join(path));
    let bytes = fs::read(resolved.as_deref().unwrap_or(path))
        .map_err(|_| fail("証明書ファイルを読み取れません"))?;
    parse(&bytes).map_err(fail)
}

///
/// 各PEMブロックの境界と証明書を個別に検証する。
/// # 概要
/// ブロック外の説明行は文字コードを問わず読み飛ばす。
/// # 引数
/// * `bytes` - 採用された証明書束のバイト列
/// # 戻り値
/// 検証済みのDER証明書、または入力値を含まない固定文言
///
fn parse(bytes: &[u8]) -> Result<Vec<CertificateDer<'static>>, &'static str> {
    const INVALID_PEM: &str = "証明書束のPEM形式が不正です";
    let mut certs = Vec::new();
    let mut block = Vec::new();
    let mut roots = RootCertStore::empty();

    /*
     * 証明書ブロックを切り出し、各証明書を信頼アンカーとして解析する
     */
    for line in bytes.split(|&byte| byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if block.is_empty() {
            if line != BEGIN {
                if is_boundary(line) {
                    return Err(INVALID_PEM);
                }
                continue;
            }
        } else if line == END {
            block.extend_from_slice(END);
            let cert = CertificateDer::from_pem_slice(&block)
                .map_err(|_| INVALID_PEM)?;
            roots.add(CertificateDer::from(cert.as_ref()))
                .map_err(|_| "証明書束に解釈できない証明書があります")?;
            certs.push(cert);
            block.clear();
            continue;
        } else if line.is_empty() || !line.iter().copied().all(|byte|
            byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=')
        ) {
            return Err(INVALID_PEM);
        }
        block.extend_from_slice(line);
        block.push(b'\n');
    }

    /*
     * 閉じていないブロックまたは証明書のない束を拒否する
     */
    if !block.is_empty() {
        return Err(INVALID_PEM);
    }
    if certs.is_empty() {
        return Err("証明書束に証明書がありません");
    }
    Ok(certs)
}

///
/// 行がPEMの開始・終了境界を表すか調べる。
/// # 引数
/// * `line` - 説明行または境界の候補
/// # 戻り値
/// 区切りに続く独立したBEGINまたはENDならtrue
///
fn is_boundary(line: &[u8]) -> bool {
    let Some(rest) = line.trim_ascii_start().strip_prefix(b"-----") else {
        return false;
    };
    let keyword = rest.split(|byte| byte.is_ascii_whitespace() || *byte == b'-')
        .next();
    matches!(keyword, Some(b"BEGIN" | b"END"))
}

#[cfg(test)]
mod tests {
    use super::parse;

    ///
    /// 説明行とPEM境界の扱いを確認する。
    /// # 注記
    /// 説明行のみの入力、他種ブロック、閉じていない証明書、および
    /// 開始のない終了境界を与えて、固定診断を照合する。
    /// # 戻り値
    /// なし。診断区分が異なればassertで失敗する。
    ///
    #[test]
    fn skips_bundle_annotations_but_rejects_bad_pem_boundaries() {
        assert_eq!(parse(b"Example CA\r\n Notes: \xff\n-----BEGINNING notes\n\
            -----ENDING notes\n").unwrap_err(),
            "証明書束に証明書がありません");
        for input in [
            &b"Title\n-----BEGIN PRIVATE KEY-----\n"[..],
            &b"-----BEGIN-----\n"[..],
            &b"-----END\n"[..],
            &b"-----BEGIN CERTIFICATE-----\n"[..],
            &b"Title\n-----END CERTIFICATE-----\n"[..],
            &b"-----BEGIN CERTIFICATE-----\n-----END PRIVATE KEY-----\n"[..],
        ] {
            assert_eq!(parse(input).unwrap_err(), "証明書束のPEM形式が不正です");
        }
    }
}
