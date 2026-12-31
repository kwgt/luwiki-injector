/*
 * Page injector for kwgt/luwiki
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */

//!
//! 結果/復旧事実と累積警告/独立した失敗診断を安全に表示する
//!

use std::fmt::Write;
use std::io;

use crate::executor::PageEvent;
use crate::executor::types::{Completion, PageExecution};
use crate::wiki_client::types::ConnectionReason;

use super::details::{DetailKind, DetailOperation, FailureDetail, FailureOrigin, PathObservation,
    RecoveryFacts, RejectedExecution, RequestState, ResultDetails};
use super::types::{Action, FailureCategory, ObservedState, OperationWarning,
    PageIdentity, PageOutcome, PagePath, PageResult, RecoveryAdvice,
    ResponseCondition, VersionSkipReason};
use super::{Failure, Report, Summary};

///
/// 検証済みのWikiパスと段階・結果の分類を1行で詳細表示へ渡す。
///
/// # 引数
/// * `writer` - 詳細経過の出力先
/// * `event` - ページの開始・進行・確定結果
///
/// # 戻り値
/// 書き込みとフラッシュの結果。
///
pub(crate) fn write_page_event(
    writer: &mut impl io::Write, event: PageEvent<'_>,
) -> io::Result<()> {
    /*
     * 詳細経過には段階と結果を一行ずつ出す
     */
    match event {
        PageEvent::Started(path) => {
            writeln!(writer, "processing: page={} event=start", path.as_str())?;
        }
        PageEvent::Stage(path, stage) => {
            writeln!(writer, "processing: page={} stage={stage:?}",
                path.as_str())?;
        }
        PageEvent::HandlingFailure(..) => return Ok(()),
        PageEvent::Recorded(page) => write_recorded_page(writer,
            &page.identity().path, page.execution())?,
    }
    writer.flush()
}

///
/// ページの確定結果を詳細経過に出力する。
///
/// # 引数
/// * `writer` - 詳細経過の出力先
/// * `path` - 検証済みWikiパス
/// * `result` - ページの確定結果
///
/// # 戻り値
/// 経過行の書き込み結果。
///
pub(super) fn write_recorded_page(writer: &mut impl io::Write,
    path: &PagePath, result: &PageExecution) -> io::Result<()>
{
    let path = path.as_str();
    match result {
        PageExecution::Completed(Completion::SkippedVersion(reason)) =>
            writeln!(writer, "processing: page={path} outcome=SkippedVersion \
                reason={}", version_skip_reason(*reason)),
        PageExecution::Completed(completion) => writeln!(writer,
            "processing: page={path} outcome={completion:?}"),
        PageExecution::AppliedWithWarning(completion) => writeln!(writer,
            "processing: page={path} outcome=AppliedWithWarning \
             completion={completion:?}"),
        PageExecution::Failed(failure) => writeln!(writer,
            "processing: page={path} outcome=Failed stage={:?}",
            failure.stage()),
        PageExecution::NotExecuted => Ok(()),
    }
}

///
/// バージョン判定の理由を表示用の固定コードに変換する。
///
/// # 引数
/// * `reason` - 生の値を含まないスキップ理由
///
/// # 戻り値
/// 実行中と最終結果で共通の理由コード。
///
fn version_skip_reason(reason: VersionSkipReason) -> &'static str {
    match reason {
        VersionSkipReason::SourceMissing => "source_version_missing",
        VersionSkipReason::SourceInvalid => "source_version_invalid",
        VersionSkipReason::SourceDuplicate => "source_version_duplicate",
        VersionSkipReason::SourceMalformed => "source_front_matter_malformed",
        VersionSkipReason::WikiInvalid => "wiki_version_invalid",
        VersionSkipReason::WikiDuplicate => "wiki_version_duplicate",
        VersionSkipReason::WikiMalformed => "wiki_front_matter_malformed",
        VersionSkipReason::Equal => "versions_equal",
        VersionSkipReason::SourceOlder => "source_version_older",
    }
}

///
/// stdoutの結果とstderrの診断を分離して所有する。
///
pub(crate) struct RenderedReport {
    /// ページ結果/集計/確定復旧情報。
    pub(crate) results: String,
    /// 警告/有限分類の診断。
    pub(crate) diagnostics: String,
}

impl std::fmt::Debug for RenderedReport {
    ///
    /// 明示出力の復旧ID/pathをDebugへ再露出させない。
    ///
    /// # 引数
    /// * `f` - 表示先
    ///
    /// # 戻り値
    /// 出力のサイズだけの表示
    ///
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderedReport")
            .field("result_bytes", &self.results.len())
            .field("diagnostic_bytes", &self.diagnostics.len()).finish()
    }
}

// 表示の責務を子モジュールへ分け、集約処理から独立させる。
impl Report {
    ///
    /// 全結果と警告・主/補助/解除失敗を独立したテキストへ写す。
    ///
    /// # 概要
    /// 失敗結果にも先行警告を表示し、未知のIDや原因を補完しない。
    ///
    /// # 戻り値
    /// stdout/stderr用の安全な文字列
    ///
    pub(crate) fn render(&self) -> RenderedReport {
        self.render_after_live(true, 0)
    }

    ///
    /// 通常時の版によるスキップと、警告・異常の報告を整形する。
    ///
    /// # 戻り値
    /// 標準エラー出力へ渡す報告。標準出力用の文字列は空。
    ///
    pub(crate) fn render_normal(&self) -> RenderedReport {
        self.render_after_live(false, 0)
    }

    ///
    /// 表示モードに従い、結果・復旧情報と診断を整形する。
    ///
    /// # 引数
    /// * `verbose` - 詳細レポートの有無
    /// * `diagnosed_pages` - 診断を表示済みの計画順の先頭件数
    ///
    /// # 戻り値
    /// 標準出力と標準エラー出力の文字列。
    ///
    pub(crate) fn render_after_live(&self, verbose: bool,
        diagnosed_pages: usize) -> RenderedReport
    {
        let mut output = RenderedReport { results: String::new(),
            diagnostics: String::new() };
        let summary = self.summary();
        /*
         * 通常時は版スキップの理由と異常時の結果を表示する
         */
        if verbose {
            self.render_summary(&summary, &mut output.results);
        }
        if self.auth_failure.is_none() {
            for (index, page) in self.pages.iter().enumerate() {
                let displayed = index < diagnosed_pages;
                if verbose {
                    let start = output.diagnostics.len();
                    render_page(page, &mut output, self.bearer);
                    if displayed { output.diagnostics.truncate(start); }
                } else {
                    if !displayed {
                        output.diagnostics.push_str(&render_page_diagnostics(
                            &page.identity, &page.outcome, &page.details,
                            false, self.bearer));
                    }
                    render_normal_recovery(page, &mut output.diagnostics);
                }
            }
        }
        /*
         * 起動警告/全体失敗と拒否payloadもログ以外の結果へ残す
         */
        for warning in &self.warnings {
            let _ = writeln!(output.diagnostics, "warning: {warning}");
        }
        for warning in &self.global_warnings {
            render_warning("global", warning, &mut output);
        }
        for (index, failure) in self.failures.iter().enumerate() {
            if self.auth_failure == Some(index) { continue; }
            let _ = writeln!(output.diagnostics, "error: {}",
                failure_text(failure));
        }
        for detail in &self.global_details {
            if detail.auth_failure() {
                let _ = writeln!(output.diagnostics, "{}", auth_failure_text(
                    detail, self.bearer));
            } else {
                render_detail("global", "global", detail, &mut output);
            }
        }
        for (index, rejected) in self.rejected.iter().enumerate() {
            /*
             * 計画位置が不整合でも元payloadの全事実を表示する
             */
            let label = format!("unassigned#{index}");
            match rejected {
                RejectedExecution::Page { index, page } => {
                    let _ = writeln!(output.results,
                        "rejected_record: requested_index={index}");
                    render_page(page, &mut output, self.bearer);
                }
                RejectedExecution::Unassigned(value) => {
                    let _ = writeln!(output.results,
                        "unassigned_result: record={index} outcome={:?} \
                         stage={:?} observed={:?}", value.outcome, value.stage,
                        value.observed);
                    render_facts(&label, &value.facts, &mut output);
                    render_details(&label, &value.details, &mut output);
                }
            }
        }
        if verbose && self.auth_failure.is_none()
            && summary.not_executed > 0 && summary.failed == 0
        {
            let _ = writeln!(output.diagnostics,
                "error: 未実行のページが残っています");
        }
        if !verbose && self.auth_failure.is_none() && self.planned
            && (summary.failed > 0 || summary.not_executed > 0)
        {
            let _ = writeln!(output.diagnostics,
                "処理結果　適用{}件、スキップ{}件、失敗{}件、未実行{}件",
                summary.created + summary.updated + summary.recreated,
                summary.skipped, summary.failed, summary.not_executed);
        }
        /*
         * 通常時も異常時のページ結果と確定復旧情報を診断とともに残す
         */
        if !verbose {
            output.diagnostics.push_str(&output.results);
            output.results.clear();
        }
        output
    }

    ///
    /// 詳細レポートの先頭に計画状態と件数を表示する。
    ///
    /// # 引数
    /// * `summary` - 確定した集計
    /// * `results` - 標準出力用の文字列
    ///
    /// # 戻り値
    /// なし。
    ///
    fn render_summary(&self, summary: &Summary, results: &mut String) {
        let plan = if self.planned { "established" } else { "not-established" };
        /*
         * 計画と集計・最初の主失敗位置を確定結果から表示する
         */
        let _ = writeln!(results, "result: exit={} plan={plan}",
            self.exit_code());
        let _ = writeln!(results, "completed={}", summary.completed());
        let _ = writeln!(results,
            "created={} skipped={} updated={} recreated={} warnings={} \
             failed={} not_executed={}", summary.created, summary.skipped,
            summary.updated, summary.recreated, summary.warnings,
            summary.failed, summary.not_executed);
        if let Some(index) = summary.first_failure {
            let _ = writeln!(results, "first_failure={}",
                self.pages[index].identity.path.as_str());
        }
        if self.execution_first_failure != summary.first_failure {
            let _ = writeln!(results, "execution_first_failure={:?}",
                self.execution_first_failure);
        }
    }
}

///
/// 一件の適用結果と復旧情報を計画順に表示する。
///
/// # 概要
/// 最後段階と主原因段階は別に表示し、正常結果へ手動復旧を要求しない。
///
/// # 引数
/// * `page` - 記録済みの所有結果
/// * `output` - 分離済み出力先
///
/// # 戻り値
/// なし。本文/生応答は参照しない。
///
fn render_page(page: &PageResult, output: &mut RenderedReport, bearer: bool) {
    let path = page.identity.path.as_str();
    let (kind, entry) = page.identity.source.parts();
    let message = page_message(&page.outcome, &page.details, bearer);
    let _ = writeln!(output.results, "結果: {entry} : {message}");
    render_related_diagnostics(&mut output.results, "結果: ", entry,
        &page.details, bearer);
    if let PageOutcome::SkippedVersion(reason) = page.outcome {
        let _ = writeln!(output.results,
            "page={path} source={kind:?}:{entry} outcome=SkippedVersion \
             reason={} stage={:?}", version_skip_reason(reason), page.stage);
    } else {
        let _ = writeln!(output.results,
            "page={path} source={kind:?}:{entry} outcome={:?} stage={:?}",
            page.outcome, page.stage);
    }
    /*
     * 復旧の明示出力だけに検証済みIDと入力参照を許す
     */
    if let Some(recovery) = &page.recovery {
        if recovery.facts.old_delete_confirmed {
            let _ = writeln!(output.results,
                "結果: {entry} : 旧ページの削除を確認しました。");
        }
        render_facts(path, &recovery.facts, output);
        let _ = writeln!(output.results,
            "recovery_state: path={path} stage={:?} observed={:?}",
            recovery.stage, recovery.observed);
        if let Some(advice) = recovery.advice {
            let _ = writeln!(output.results, "manual_action: {}",
                recovery_advice(advice));
        }
    }
    /*
     * 結果がFailedでも先行警告を失わず別の診断へ表示する
     */
    render_page_details(path, &page.outcome, &page.details, output);
}

///
/// 実行中の表示に使う診断行だけを取り出す。
///
/// # 引数
/// * `identity` - 検証済みWikiパスと入力参照
/// * `outcome` - ページの確定結果
/// * `details` - 安全な操作警告と失敗分類
/// * `verbose` - 詳細モードか
/// * `bearer` - Bearer認証を使用したか
///
/// # 戻り値
/// 診断行。復旧情報は最終表示のために保持する。
///
pub(crate) fn render_page_diagnostics(identity: &PageIdentity, outcome: &PageOutcome,
    details: &ResultDetails, verbose: bool, bearer: bool) -> String
{
    let mut output = RenderedReport { results: String::new(),
        diagnostics: String::new() };
    let (_, entry) = identity.source.parts();
    if matches!(outcome, PageOutcome::Failed { .. }
        | PageOutcome::AppliedWithWarning { .. } | PageOutcome::NotExecuted)
        || (!verbose && matches!(outcome, PageOutcome::SkippedVersion(_)))
    {
        let label = if verbose { "診断: " } else { "" };
        let _ = writeln!(output.diagnostics, "{label}{entry} : {}",
            page_message(outcome, details, bearer));
    }
    let label = if verbose { "診断: " } else { "" };
    render_related_diagnostics(&mut output.diagnostics, label, entry,
        details, bearer);
    if verbose {
        render_page_details(identity.path.as_str(), outcome, details,
            &mut output);
    } else {
        for warning in &details.warnings {
            let reason = match warning.observed {
                ObservedState::Applied | ObservedState::Deleted => {
                    let response = match warning.response {
                        ResponseCondition::Http(status) => format!("HTTP {status}"),
                        ResponseCondition::ResponseUncertain => "応答未確認".to_owned(),
                    };
                    let state = if warning.observed == ObservedState::Deleted {
                        "旧ページの削除"
                    } else { "目的状態" };
                    format!("操作時に異常がありました（{response}）。再照合で{state}を確認しました。")
                }
                _ => warning.detail.as_ref().map_or_else(
                    || "異常応答を受信しました。".to_owned(),
                    |detail| detail_message(detail, bearer)),
            };
            let _ = writeln!(output.diagnostics, "{entry} : 警告。{reason}");
        }
        if details.stop.is_some() {
            let _ = writeln!(output.diagnostics,
                "{entry} : 再作成の応答が確定しなかったため、後続を停止しました。");
        }
    }
    output.diagnostics
}

///
/// 状態確認やロック解除の失敗を元の失敗とは別に説明する。
/// # 引数
/// * `output` - 診断の出力先
/// * `label` - 表示形式に応じた固定接頭辞
/// * `entry` - 入力参照
/// * `details` - 確定した失敗情報
/// * `bearer` - Bearer認証を使用したか
/// # 戻り値
/// なし
///
fn render_related_diagnostics(output: &mut String, label: &str, entry: &str,
    details: &ResultDetails, bearer: bool)
{
    for detail in &details.auxiliary {
        let _ = writeln!(output, "{label}{entry} : 状態確認中。{}",
            detail_message(detail, bearer));
    }
    if let Some(detail) = &details.cleanup {
        let _ = writeln!(output, "{label}{entry} : {}",
            detail_message(detail, bearer));
    }
}

///
/// 通常・詳細で共通のページ結果を言葉で表す。
/// # 引数
/// * `outcome` - ページ結果
/// * `details` - 原因の確定情報
/// * `bearer` - Bearer認証を使用したか
/// # 戻り値
/// 入力参照に続ける表示文
///
fn page_message(outcome: &PageOutcome, details: &ResultDetails, bearer: bool)
    -> String
{
    match outcome {
        PageOutcome::Created => "作成しました。".to_owned(),
        PageOutcome::Updated => "本文を更新しました。".to_owned(),
        PageOutcome::Recreated => "再作成しました。".to_owned(),
        PageOutcome::SkippedIdentical =>
            "Wikiと本文が一致するため、変更しませんでした。".to_owned(),
        PageOutcome::SkippedVersion(reason) =>
            version_skip_message(*reason).to_owned(),
        PageOutcome::AppliedWithWarning { action, .. } => {
            let label = match action {
                Action::Create => "作成",
                Action::Update => "更新",
                Action::Recreate => "再作成",
            };
            format!("操作時に異常がありましたが、{label}後の目的状態を確認しました。")
        }
        PageOutcome::Failed { category, .. } => details.primary.as_ref()
            .map_or_else(|| category_text(*category).to_owned(),
                |detail| detail_message(detail, bearer)),
        PageOutcome::NotExecuted =>
            "実行全体の停止により処理しませんでした。".to_owned(),
    }
}

///
/// 元の操作と観測結果に沿って診断する。
/// # 引数
/// * `detail` - 安全な失敗事実
/// * `bearer` - Bearer認証を使用したか
/// # 戻り値
/// 操作、理由、必要に応じてHTTP statusと確認事項を含む診断
///
fn detail_message(detail: &FailureDetail, bearer: bool) -> String {
    let (operation, scope) = match detail.operation {
        Some(DetailOperation::Lookup) => ("ページの照会", "read"),
        Some(DetailOperation::ReadSource) => ("本文の取得", "read"),
        Some(DetailOperation::ReadMeta) => ("ページ情報の取得", "read"),
        Some(DetailOperation::CreateDraft) => ("ページの作成", "create"),
        Some(DetailOperation::AcquireLock) =>
            ("ロックの取得", "create または update"),
        Some(DetailOperation::RenewLock) =>
            ("ロックの延長", "create または update"),
        Some(DetailOperation::ReleaseLock) => ("ロックの解除", "update"),
        Some(DetailOperation::PutSource) => ("本文の更新", "update"),
        Some(DetailOperation::DeletePage) => ("旧ページの削除", "delete"),
        Some(DetailOperation::Initialize | DetailOperation::CheckAuth) =>
            ("Wikiへの接続", "read"),
        None => ("ページ処理", ""),
    };
    if detail.kind == DetailKind::Http && detail.status == Some(403) {
        let advice = if bearer {
            format!("Bearerトークンの {scope} スコープと対象パスの制限を確認してください。")
        } else { "ユーザーに対象操作の権限があるか確認してください。".to_owned() };
        let state = if detail.operation == Some(DetailOperation::PutSource) {
            "本文の反映とロックの解除は確認できていません。"
        } else { "" };
        return format!("Wikiが{operation}を拒否しました（HTTP 403）。{state}{advice}");
    }
    let category = detail.category();
    let connection = connection_text(detail);
    let reason = connection.unwrap_or_else(|| category_text(category));
    let uncertainty = if connection.is_some() && category == FailureCategory::Uncertain {
        category_text(category)
    } else { "" };
    let status = detail.status.map_or_else(String::new,
        |status| format!("（HTTP {status}）"));
    format!("{operation}で異常が発生しました{status}。{reason}{uncertainty}")
}

///
/// 失敗分類を日本語の理由に写す。
/// # 引数
/// * `category` - 失敗分類
/// # 戻り値
/// 固定診断文
///
fn category_text(category: FailureCategory) -> &'static str {
    match category {
        FailureCategory::Authentication => "Wikiへの認証に失敗しました。",
        FailureCategory::Permission => "Wikiが操作を拒否しました。",
        FailureCategory::Conflict => "ページの状態が競合しました。",
        FailureCategory::Rejected => "Wikiが要求を受け付けませんでした。",
        FailureCategory::Http(_) => "Wikiから異常な応答が返りました。",
        FailureCategory::Transport => "Wikiとの通信に失敗しました。",
        FailureCategory::Uncertain => "操作が適用されたか確認できませんでした。",
        FailureCategory::NotApplied => "操作の適用を確認できませんでした。",
        FailureCategory::RecreationFailed => "ページを再作成できませんでした。",
        FailureCategory::Deadline => "処理期限に達しました。",
        FailureCategory::ExecutionUnavailable => "実行処理を利用できません。",
        FailureCategory::Logging => "ログ出力を初期化できませんでした。",
        FailureCategory::Cancelled => "処理が取り消されました。",
        FailureCategory::Protocol => "応答の形式が不正です。",
        FailureCategory::InvalidBody => "Wikiの本文を読み取れませんでした。",
        FailureCategory::Io => "読み書きに失敗しました。",
        FailureCategory::Worker => "実行中の処理が失敗しました。",
        FailureCategory::Internal => "処理結果の整合性を確認できませんでした。",
        FailureCategory::LockUnavailable => "使用可能なロックを確認できませんでした。",
    }
}

///
/// 版比較のスキップ理由を日本語で返す。
/// # 引数
/// * `reason` - 版比較の結果
/// # 戻り値
/// 入力の実値を含めない固定文
///
fn version_skip_message(reason: VersionSkipReason) -> &'static str {
    match reason {
        VersionSkipReason::SourceMissing =>
            "変更しませんでした。入力に version がありません。",
        VersionSkipReason::SourceInvalid =>
            "変更しませんでした。入力の version が不正です。",
        VersionSkipReason::SourceDuplicate =>
            "変更しませんでした。入力の version が重複しています。",
        VersionSkipReason::SourceMalformed =>
            "変更しませんでした。入力のfront matterを解析できません。",
        VersionSkipReason::WikiInvalid =>
            "変更しませんでした。Wikiの version が不正です。",
        VersionSkipReason::WikiDuplicate =>
            "変更しませんでした。Wikiの version が重複しています。",
        VersionSkipReason::WikiMalformed =>
            "変更しませんでした。Wikiのfront matterを解析できません。",
        VersionSkipReason::Equal =>
            "Wikiと入力のバージョンが同じため、更新をスキップしました。",
        VersionSkipReason::SourceOlder =>
            "Wikiのバージョンが入力より新しいため、更新をスキップしました。",
    }
}

///
/// 手動復旧に必要な既知情報だけを簡潔に出す。
/// # 引数
/// * `page` - 確定したページ結果
/// * `output` - 最終表示の出力先
/// # 戻り値
/// なし
///
fn render_normal_recovery(page: &PageResult, output: &mut String) {
    let Some(recovery) = &page.recovery else { return; };
    let facts = &recovery.facts;
    let may_have_written = page.details.primary.as_ref().is_some_and(|detail|
        detail.sent == Some(RequestState::Started) && matches!(detail.operation,
            Some(DetailOperation::PutSource | DetailOperation::DeletePage)));
    if recovery.advice.is_none() || !(facts.old_delete_confirmed
        || facts.draft_id.is_some() || may_have_written
        || page.details.cleanup.is_some() || page.details.stop.is_some())
    { return; }
    /* 参照と観測済みの値だけを表示し、未知の状態を補完しない。 */
    let (_, entry) = page.identity.source.parts();
    let _ = write!(output, "{entry} の復旧情報（投入先 {}）",
        page.identity.path.as_str());
    if let Some(id) = &facts.old_id { let _ = write!(output, " 旧ID {}", id.as_str()); }
    if let Some(revision) = facts.old_revision { let _ = write!(output, " 旧版 {revision}"); }
    if let Some(id) = &facts.draft_id { let _ = write!(output, " 新ID {}", id.as_str()); }
    let _ = writeln!(output);
    if facts.old_delete_confirmed {
        let _ = writeln!(output, "  旧ページの削除を確認しました。");
    }
    if let Some(locked) = facts.lock_observed {
        let state = if locked { "あり" } else { "なし" };
        let _ = writeln!(output, "  再照合時のロック状態は{state}でした。");
    }
    if recovery.observed == ObservedState::Unknown && may_have_written {
        let _ = writeln!(output, "  操作が適用されたか確認できませんでした。");
    }
    if facts.lock_observed.is_none() && page.details.cleanup.is_some() {
        let _ = writeln!(output, "  ロックが解除されたか確認できませんでした。");
    }
    if let Some(advice) = recovery.advice {
        let _ = writeln!(output, "  {}", recovery_advice(advice));
    }
}

///
/// ページの詳細事実と失敗分類を共通の形式で表示する。
///
/// # 引数
/// * `path` - 検証済みWikiパス
/// * `outcome` - ページの確定結果
/// * `details` - 操作警告と失敗分類
/// * `output` - 結果と診断の出力先
///
/// # 戻り値
/// なし。
///
fn render_page_details(path: &str, outcome: &PageOutcome,
    details: &ResultDetails, output: &mut RenderedReport)
{
    render_details(path, details, output);
    if let PageOutcome::Failed { category, stage } = outcome {
        let _ = writeln!(output.diagnostics,
            "error: page={path} category={category:?} stage={stage:?}");
    }
}

///
/// 観測した識別情報だけを明示復旧出力へ写す。
///
/// # 概要
/// 旧新ID・削除・lockとpath照会履歴を分け、未確認は補完しない。
///
/// # 引数
/// * `label` - 検証済みpathまたは固定の未割当識別子
/// * `facts` - 未確認を補完していない事実
/// * `output` - 分離済み出力先
///
/// # 戻り値
/// なし。path履歴を現在の状態として表示しない。
///
fn render_facts(label: &str, facts: &RecoveryFacts,
    output: &mut RenderedReport)
{
    /*
     * UnknownをNoneのまま表示しold/newと削除/lockの確認を分ける
     */
    let _ = writeln!(output.results,
        "recovery: path={label} old_id={:?} revision={:?} draft_id={:?} \
         old_delete_confirmed={} old_lock_observed={:?} \
         reconcile_lock_observed={:?}",
        facts.old_id.as_ref().map(|v| v.as_str()), facts.old_revision,
        facts.draft_id.as_ref().map(|v| v.as_str()),
        facts.old_delete_confirmed, facts.old_lock_observed,
        facts.lock_observed);
    let (state, id) = match &facts.path_observed {
        PathObservation::Unknown => ("Unknown", None),
        PathObservation::Absent => ("Absent", None),
        PathObservation::Deleted => ("Deleted", None),
        PathObservation::Found(id) => ("Found", Some(id.as_str())),
    };
    let _ = writeln!(output.results,
        "path_history: path={label} state={state} id={id:?}");
}

///
/// 結果とは独立した警告と失敗のロールを表示する。
///
/// # 概要
/// cleanupの関数試行とHTTP送信状態を混同せず安全停止も表示する。
///
/// # 引数
/// * `label` - 出力対象の安全な識別子
/// * `details` - 警告/主/補助/解除/停止
/// * `output` - 分離済み出力先
///
/// # 戻り値
/// なし。警告の順序を変更しない。
///
fn render_details(label: &str, details: &ResultDetails,
    output: &mut RenderedReport)
{
    /*
     * 先行操作の順序を保ち、異なる失敗のロールを明示する
     */
    for warning in &details.warnings { render_warning(label, warning, output); }
    if let Some(primary) = &details.primary {
        render_detail(label, "primary", primary, output);
    }
    for auxiliary in &details.auxiliary {
        render_detail(label, "auxiliary", auxiliary, output);
    }
    if let Some(cleanup) = &details.cleanup {
        render_detail(label, "cleanup", cleanup, output);
    }
    if details.primary.is_some() || !details.auxiliary.is_empty()
        || details.cleanup_attempted || details.stop.is_some()
    {
        let _ = writeln!(output.results,
            "execution_facts: path={label} cleanup_attempted={} stop={:?}",
            details.cleanup_attempted, details.stop);
    }
    if let Some(reason) = &details.stop {
        let _ = writeln!(output.diagnostics,
            "error: page={label} safety_stop={reason:?}");
    }
}

///
/// statusなしも一件の操作警告として表示する。
///
/// # 引数
/// * `label` - 安全な対象識別子
/// * `warning` - 確定観測と元詳細
/// * `output` - 分離済み出力先
///
/// # 戻り値
/// なし。Disconnectedを推測しない。
///
fn render_warning(label: &str, warning: &OperationWarning,
    output: &mut RenderedReport)
{
    let _ = writeln!(output.diagnostics,
        "warning: page={label} operation={:?} response={:?} observed={:?}",
        warning.operation, warning.response, warning.observed);
    if let Some(detail) = &warning.detail {
        render_detail(label, "warning", detail, output);
    }
}

///
/// 元詳細と保管causeをロールを分けて表示する。
///
/// # 引数
/// * `label` - 安全な対象識別子
/// * `role` - 呼出元の固定ロール
/// * `detail` - 原文を持たない有限事実
/// * `output` - 分離済み出力先
///
/// # 戻り値
/// なし。IDは明示復旧出力だけに許す。
///
fn render_detail(label: &str, role: &str, detail: &FailureDetail,
    output: &mut RenderedReport)
{
    let _ = writeln!(output.diagnostics,
        "detail: page={label} role={role} facts={detail:?}");
    if let Some(message) = connection_text(detail) {
        let _ = writeln!(output.diagnostics,
            "connection: page={label} role={role} {message}");
    }
    if let Some(id) = &detail.known_id {
        let _ = writeln!(output.results,
            "operation_fact: path={label} role={role} id={}", id.as_str());
    }
    if let Some(cause) = &detail.cause {
        render_detail(label, "stored_cause", cause, output);
    }
}

///
/// 応答未観測のWiki通信失敗を承認済みの固定文言へ変換する。
/// # 概要
/// 共有期限と下位エラーのタイムアウトを別々の根拠から表示する。
/// # 引数
/// * `detail` - 元の処理段階・応答観測を保持した失敗
/// # 戻り値
/// 対象の失敗にのみ固定診断を返す。
///
fn connection_text(detail: &FailureDetail) -> Option<&'static str> {
    /*
     * 送信開始と応答未観測が確定しているWiki操作だけを扱う
     */
    if detail.origin != FailureOrigin::Wiki
        || detail.sent != Some(RequestState::Started)
        || detail.status.is_some()
    {
        return None;
    }
    if detail.kind == DetailKind::Deadline {
        return Some("Wikiからの応答を確認する前に処理期限に達しました。");
    }

    /*
     * 取得した有限理由から固定文言を選ぶ
     */
    Some(match detail.connection_reason? {
        ConnectionReason::Dns =>
            "Wikiへの接続に使うホスト名を解決できませんでした。\
             接続先の名前とDNS設定を確認してください。",
        ConnectionReason::Refused =>
            "Wikiへの接続に使うTCP接続が拒否されました。\
             接続先と待ち受けポートを確認してください。",
        ConnectionReason::Timeout => "Wikiとの通信がタイムアウトしました。",
        ConnectionReason::UntrustedIssuer =>
            "WikiのTLS証明書を検証できませんでした。発行元を信頼できません。\
             サーバーの証明書チェーンと信頼するPEM束を確認してください。",
        ConnectionReason::NameMismatch =>
            "WikiのTLS証明書を検証できませんでした。\
             接続先のホスト名が証明書と一致しません。",
        ConnectionReason::Expired =>
            "WikiのTLS証明書を検証できませんでした。\
             証明書の有効期限が切れています。",
        ConnectionReason::NotYetValid =>
            "WikiのTLS証明書を検証できませんでした。\
             証明書はまだ有効になっていません。",
        ConnectionReason::Certificate =>
            "WikiのTLS証明書を検証できませんでした。",
        ConnectionReason::Unknown =>
            "Wikiとの通信に失敗し、HTTP応答を確認できませんでした。",
    })
}

///
/// Wiki事前確認で分かった失敗理由を表示する。
/// # 引数
/// * `detail` - 事前確認の失敗
/// * `bearer` - Bearer認証を使用したか
/// # 戻り値
/// 全体の診断文
///
fn auth_failure_text(detail: &FailureDetail, bearer: bool) -> String {
    if let Some(reason) = connection_text(detail) { return reason.to_owned(); }
    match (detail.kind, detail.status) {
        (DetailKind::Authentication, _) =>
            "Wikiの認証情報をHTTP要求に設定できませんでした。".to_owned(),
        (DetailKind::Http, Some(401)) =>
            "Wikiへの認証に失敗しました。設定した認証情報を確認してください（HTTP 401）。".to_owned(),
        (DetailKind::Http, Some(403)) if bearer =>
            "Wikiへの接続に使用したBearerトークンに read スコープがありません（HTTP 403）。".to_owned(),
        (DetailKind::Http, Some(status)) =>
            format!("Wikiが認証の事前確認を拒否しました（HTTP {status}）。"),
        (DetailKind::Deadline, _) => "Wikiの認証確認中に処理期限に達しました。".to_owned(),
        (DetailKind::Cancelled, _) => "Wikiの認証確認は取り消されました。".to_owned(),
        (DetailKind::Protocol, _) => "Wikiの認証確認で不正な応答を受信しました。".to_owned(),
        _ => "Wikiの認証を確認できませんでした。".to_owned(),
    }
}

///
/// 全体失敗の有限分類を表示する。
///
/// # 引数
/// * `failure` - 原文を持たない全体失敗
///
/// # 戻り値
/// 公開可能な診断
///
fn failure_text(failure: &Failure) -> String {
    match failure {
        Failure::Cli =>
            "コマンドライン引数が不正です。--helpを確認してください".to_owned(),
        Failure::Collection(error) => error.to_string(),
        Failure::Input(message) | Failure::SourceExecution { message, .. } =>
            (*message).to_owned(),
        Failure::Execution { category: FailureCategory::ExecutionUnavailable,
                             .. } =>
            "実行処理はまだ利用できません".to_owned(),
        Failure::Execution { category, stage } =>
            format!("category={category:?} stage={stage:?}"),
    }
}

///
/// 自動操作を指示しない既存の手動確認方針を表示する。
///
/// # 引数
/// * `advice` - callerの有限方針
///
/// # 戻り値
/// 秘密や任意の外部messageを含まない文面
///
fn recovery_advice(advice: RecoveryAdvice) -> &'static str {
    match advice {
        RecoveryAdvice::InspectBeforeRetry =>
            "サーバー状態を照合し、再実行は手動で判断してください",
        RecoveryAdvice::RecreateManually =>
            "旧ページは自動復元されません。状態確認後に手動で再作成してください",
        RecoveryAdvice::InspectDraft =>
            "判明した作成先IDの状態を確認し、手動で対応してください",
        RecoveryAdvice::ResolveConflict =>
            "他者変更を確認し、競合解消後の実行を手動で判断してください",
    }
}
