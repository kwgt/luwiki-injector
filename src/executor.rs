/*
 * Page injector for kwgt/luwiki
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */

//!
//! 成立計画の所有・共有停止と私有の順序付きページ実行基盤
//!

pub(crate) mod compare;
mod normal;
mod prepare;
mod reconcile;
pub(crate) mod report;
pub(crate) mod types;
mod version;

use std::fmt;
use std::future::Future;
use std::sync::Arc;

use crate::cmd_args::ResolvedRunConfig;
use crate::cmd_args::resolve::Mode;
use crate::projection::ProjectionPlan;
use crate::report::types::{PagePath, ProcessingStage};
use crate::source::{CancelOnDrop, StopContext};
use crate::wiki_client::WikiClient;
use crate::wiki_client::adapter::execution_failure;

use self::types::{ExecutionBatch, ExecutionPage, ExecutorFailure, LocalKind,
    PageFlow, PageStep};

///
/// 一件のページ処理を表示側に通知する。
///
pub(crate) enum PageEvent<'a> {
    /// 処理を始めるページの検証済みWikiパス。
    Started(&'a PagePath),
    /// 操作へ進んだページと処理段階。
    Stage(&'a PagePath, ProcessingStage),
    /// 異常を観測し、結果の確定前に再照合や解除へ進む。
    HandlingFailure(&'a PagePath, &'a ExecutorFailure, ProcessingStage),
    /// 実行基盤に記録された確定結果。
    Recorded(&'a ExecutionPage),
}

///
/// ページ結果が確定する前の操作通知。
///
pub(crate) enum OperationUpdate<'a> {
    /// 到達した処理段階。
    Stage(ProcessingStage),
    /// 確認した失敗と、その後に入る処理段階。
    HandlingFailure(&'a ExecutorFailure, ProcessingStage),
}

/// 一件の操作中の通知先。
type StageObserver<'a> = dyn FnMut(OperationUpdate<'_>) + Send + 'a;

///
/// 計画と同一停止contextを保つ実行側所有者。
///
pub(crate) struct Executor {
    /// workerへ共有する全件検証済み計画。
    plan: Arc<ProjectionPlan>,
    /// 同じcontextから生成した単発クライアント。
    client: WikiClient,
    /// 検証済みの衝突モード。認証情報を複製しない。
    mode: Mode,
    /// 取得から呼出側が引き継ぐ同じ停止境界。
    stop: StopContext,
}

impl Executor {
    ///
    /// 計画を単回消費して通常processorを確定順に実行する。
    ///
    /// # 戻り値
    /// 元失敗/観測事実と先行結果・後続未実行。Reportへは投影しない。
    ///
    pub(crate) async fn run(self) -> ExecutionBatch {
        self.run_observed(|_| ()).await
    }

    ///
    /// 計画順にページを処理し、開始と結果確定を通知する。
    ///
    /// # 引数
    /// * `observe` - 結果や停止判断を変更しない表示側の通知先
    ///
    /// # 戻り値
    /// 確定結果・後続未実行・停止を保持する実行報告。
    ///
    pub(crate) async fn run_observed(
        self, mut observe: impl FnMut(PageEvent<'_>) + Send,
    ) -> ExecutionBatch {
        self.drive(&mut normal::NormalProcessor, &mut observe).await
    }

    ///
    /// 成立済み計画を所有し、HTTPなしで実行基盤を準備する。
    ///
    /// # 概要
    /// 呼出側は取得・検証・計画の同じcontext cloneを渡す。
    /// 期限一致だけで以前の取消flag同一性を遡及証明しない。
    ///
    /// # 引数
    /// * `plan` - 製品の全件検証/整列入口で成立した計画
    /// * `config` - 検証済み設定。秘密値は結果へ保持しない。
    /// * `stop` - 設定の同じ絶対期限・共有取消context
    ///
    /// # 戻り値
    /// 実行基盤、または安全な開始前失敗
    ///
    pub(crate) fn new(plan: ProjectionPlan, config: &ResolvedRunConfig,
        stop: StopContext) -> Result<Self, ExecutorFailure>
    {
        /*
         * 新contextや期限の再起算を許さず送信前に照合する
         */
        let stage = ProcessingStage::Preflight;
        if stop.deadline() != config.deadline() {
            return Err(ExecutorFailure::local(LocalKind::ContextMismatch,
                stage));
        }
        stop.checkpoint().map_err(|error|
            ExecutorFailure::stopped(error, stage))?;
        let client = WikiClient::new(config, stop.clone()).map_err(|failure|
            ExecutorFailure::Wiki(execution_failure(failure, stage,
                Vec::new())))?;
        let mode = match &config.settings().mode {
            Mode::Error => Mode::Error,
            Mode::Update => Mode::Update,
            Mode::Overwrite => Mode::Overwrite,
            Mode::VersionCompare => Mode::VersionCompare,
        };
        Ok(Self { plan: Arc::new(plan), client, mode, stop })
    }

    ///
    /// ページ開始前にWikiの認証を確認する。
    /// # 戻り値
    /// 確認成功、またはページに属さない実行失敗。
    ///
    pub(crate) async fn check_auth(&self) -> Result<(), ExecutorFailure> {
        self.client.check_auth().await.map_err(|failure|
            ExecutorFailure::Wiki(execution_failure(failure,
                ProcessingStage::Preflight, Vec::new())))
    }

    ///
    /// 私有processorを一件ずつawaitし先行結果を維持する。
    ///
    /// # 概要
    /// 通常モードprocessorを接続し、公開run成功stubは設けない。
    /// 結果返却の通常失敗で取消guardを発火させない。
    ///
    /// # 引数
    /// * `processor` - crate外へ公開しない一件処理の所有者
    /// * `observe` - ページの開始と確定結果の通知先
    ///
    /// # 戻り値
    /// 投影前の順序付き結果と未実行・安全な停止
    ///
    async fn drive<P: PageProcessor>(
        &self, processor: &mut P,
        observe: &mut (impl FnMut(PageEvent<'_>) + Send),
    ) -> ExecutionBatch {
        let mut batch = ExecutionBatch::new(&self.plan);
        let mut guard = CancelOnDrop::new(self.stop.clone());
        /*
         * 共有停止を確認し計画順の一件だけを開始する
         */
        for index in 0..self.plan.pages().len() {
            if let Err(error) = self.stop.checkpoint() {
                batch.stop_before_page(ExecutorFailure::stopped(error,
                    ProcessingStage::Preflight));
                break;
            }
            let path = &self.plan.pages()[index].identity().path;
            observe(PageEvent::Started(path));
            let step = processor.process(index, self, &mut |update| {
                let event = match update {
                    OperationUpdate::Stage(stage) =>
                        PageEvent::Stage(path, stage),
                    OperationUpdate::HandlingFailure(failure, next) =>
                        PageEvent::HandlingFailure(path, failure, next),
                };
                observe(event);
            }).await;
            let flow = step.flow();
            /*
             * 確定結果を記録してから次のページの処理可否を適用する
             */
            if let Err(failure) = batch.record(index, step) {
                batch.stop_before_page(failure);
                break;
            }
            observe(PageEvent::Recorded(&batch.pages()[index]));
            if flow == PageFlow::Stop { break; }
        }
        /*
         * 通常返却は取消を解除し最終停止でも先行結果を失わない
         */
        guard.disarm();
        if let Err(error) = self.stop.checkpoint() {
            batch.stop_before_page(ExecutorFailure::stopped(error,
                ProcessingStage::Preflight));
        }
        batch
    }
}

impl fmt::Debug for Executor {
    ///
    /// 接続先・本文・識別子を表示せず計画件数だけを表示する。
    ///
    /// # 引数
    /// * `f` - 表示先
    ///
    /// # 戻り値
    /// 安全な表示
    ///
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Executor").field("pages", &self.plan.pages().len())
            .finish()
    }
}

///
/// 通常処理の具体実装を外部へ露出しない私有境界。
///
trait PageProcessor: Send {
    ///
    /// 指定位置の一件を完了または元失敗として返す。
    ///
    /// # 引数
    /// * `index` - 次に一度だけ処理する計画位置
    /// * `executor` - 計画と共有停止の所有者
    /// * `stage` - 到達した段階の通知先
    ///
    /// # 戻り値
    /// 実処理の結果。未実装を成功へ補完しない。
    ///
    fn process(
        &mut self, index: usize, executor: &Executor,
        stage: &mut StageObserver<'_>,
    ) -> impl Future<Output = PageStep> + Send;
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod real_wiki_tests;
