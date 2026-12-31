/*
 * Page injector for kwgt/luwiki
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */

//!
//! 対話端末の1行にページ処理の進捗を表示する
//!

use std::ffi::OsStr;
use std::io::{self, Write};

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::executor::PageEvent;
use crate::executor::types::PageExecution;

///
/// 確定件数と対話端末の描画状態。
///
pub(crate) struct Progress {
    /// 確定計画の対象件数。
    pub(crate) total: usize,
    /// 完了または警告付き適用として記録した件数。
    completed: usize,
    /// バーの完了部分に色を付けるか。
    color: bool,
    /// 端末に進捗の表示を始めたか。
    active: bool,
    /// 進捗の書き込みまたはフラッシュで失敗したか。
    failed: bool,
}

impl Progress {
    ///
    /// 端末の色指定を読み、最初のページ通知を待つ。
    ///
    /// # 引数
    /// * `terminal` - TERMの値
    ///
    /// # 戻り値
    /// まだ出力を行っていない進捗表示。
    ///
    pub(crate) fn new(terminal: Option<&OsStr>) -> Self {
        let term = terminal.and_then(OsStr::to_str).unwrap_or_default();
        let color = std::env::var_os("NO_COLOR").is_none()
            && !term.contains("mono")
            && (std::env::var_os("COLORTERM").is_some_and(|v| !v.is_empty())
                || term == "linux" || term.contains("color")
                || ["xterm", "screen", "tmux", "rxvt", "vte", "kitty",
                    "alacritty", "foot", "wezterm"].iter()
                    .any(|family| term.starts_with(family)));
        Self { total: 0, completed: 0, color, active: false, failed: false }
    }

    ///
    /// 完了件数と診断を反映し、診断の下にバーを表示する。
    ///
    /// # 引数
    /// * `event` - 実行側からの通知
    /// * `diagnostics` - バーの上に残す診断行
    ///
    /// # 戻り値
    /// 描画と診断の出力に成功したか。
    ///
    pub(crate) fn observe(&mut self, event: PageEvent<'_>, diagnostics: &str)
        -> bool
    {
        let path = match event {
            PageEvent::Started(path) => path.as_str(),
            PageEvent::HandlingFailure(path, ..) => path.as_str(),
            PageEvent::Stage(..) => return !self.failed,
            PageEvent::Recorded(page) => {
                if matches!(page.execution(), PageExecution::Completed(_)
                    | PageExecution::AppliedWithWarning(_))
                {
                    self.completed += 1;
                }
                ""
            }
        };
        if !self.failed {
            self.draw(path, diagnostics, false);
        }
        !self.failed
    }

    ///
    /// 進捗行を書き換え、終了時はカーソルを次の行に進める。
    ///
    /// # 引数
    /// * `path` - 処理中のWikiパス。確定後は空文字列
    /// * `diagnostics` - バーの上に残す診断行
    /// * `finished` - 最終表示の後で改行するか
    ///
    /// # 戻り値
    /// なし。失敗した場合は以降の再描画を抑える。
    ///
    fn draw(&mut self, path: &str, diagnostics: &str, finished: bool) {
        let stderr = io::stderr();
        let columns = terminal_columns(&stderr).saturating_sub(1);
        let frame = self.format_frame(path, diagnostics, columns, finished);
        self.active = true;
        let mut stderr = stderr.lock();
        self.failed |= stderr.write_all(frame.as_bytes())
            .and_then(|_| stderr.flush()).is_err();
    }

    ///
    /// 現在行を消し、診断と新しい進捗行を順に組み立てる。
    ///
    /// # 引数
    /// * `path` - 現在のWikiパス
    /// * `diagnostics` - 改行で区切られた診断行
    /// * `columns` - バーに使用する表示列数
    /// * `finished` - 最終表示の後に改行するか
    ///
    /// # 戻り値
    /// 標準エラー出力へ一度に送る描画内容。
    ///
    fn format_frame(&self, path: &str, diagnostics: &str, columns: usize,
        finished: bool) -> String
    {
        let line = self.format_line(path, columns);
        let reset = if self.failed && self.color { "\x1b[0m" } else { "" };
        let end = if finished { "\r\n" } else { "" };
        let diagnostics = diagnostics.replace('\n', "\r\n");
        format!("{reset}\r\x1b[2K{diagnostics}{line}{end}")
    }

    ///
    /// バーと件数の右側にWikiパスを収める。
    ///
    /// # 引数
    /// * `path` - 処理中のWikiパス。確定後は空文字列
    /// * `columns` - 使用できる表示列数
    ///
    /// # 戻り値
    /// 着色と省略を反映した表示行。
    ///
    fn format_line(&self, path: &str, columns: usize) -> String {
        let count = format!("{}/{}", self.completed, self.total);
        /*
         * 端末が狭いときも、パスを表示する列を確保する
         */
        let available = columns.saturating_sub(count.len());
        let reserved = (available / 2).min(14);
        let bar_width = available.saturating_sub(3 + reserved).min(20);
        let filled = self.completed.saturating_mul(bar_width) / self.total;
        let (color, reset) = if self.color && filled > 0 {
            ("\x1b[32m", "\x1b[0m")
        } else {
            ("", "")
        };

        /*
         * 色の制御文字を除いた表示幅でパスの残り列数を求める
         */
        let (mut line, used) = if bar_width == 0 {
            (fit_line(&count, columns), count.len())
        } else {
            let done = "=".repeat(filled);
            let remaining = "-".repeat(bar_width - filled);
            (format!("[{color}{done}{reset}{remaining}] {count}"),
                bar_width + 3 + count.len())
        };
        let path_columns = columns.saturating_sub(used + 2);
        if !path.is_empty() && path_columns > 0 {
            line.push_str("  ");
            line.push_str(&fit_line(path, path_columns));
        }
        line
    }

    ///
    /// パスを消して最終件数を残し、診断の開始位置へ改行する。
    ///
    /// # 戻り値
    /// 進捗表示とその終了処理が成功したか。
    ///
    pub(crate) fn finish(&mut self) -> bool {
        if self.active {
            self.draw("", "", true);
        }
        !self.failed
    }
}

///
/// 標準エラー出力が接続された端末の表示幅を取得する。
///
/// # 引数
/// * `stderr` - 進捗の出力先
///
/// # 戻り値
/// 表示列数。取得できない端末ではCOLUMNSまたは80列。
///
fn terminal_columns(stderr: &io::Stderr) -> usize {
    #[cfg(unix)]
    if let Ok(size) = rustix::termios::tcgetwinsize(stderr)
        && size.ws_col > 0
    {
        return usize::from(size.ws_col);
    }
    #[cfg(not(unix))]
    let _ = stderr;

    std::env::var("COLUMNS").ok().and_then(|n| n.parse().ok())
        .filter(|&n| n > 0).unwrap_or(80)
}

///
/// 表示列数を上限として行末を省略する。
///
/// # 引数
/// * `text` - 表示する1行
/// * `columns` - 使用できる表示列数
///
/// # 戻り値
/// 端末の表示幅に収まる文字列。
///
fn fit_line(text: &str, columns: usize) -> String {
    if text.width_cjk() <= columns {
        return text.to_owned();
    }
    if columns < 3 {
        return ".".repeat(columns);
    }
    let budget = columns - 3;
    let mut width = 0;
    let mut end = 0;
    /*
     * UTF-8文字境界で切り、結合列を含む接頭辞の幅も照合する
     */
    for (index, ch) in text.char_indices() {
        width += ch.width_cjk().unwrap_or(0);
        if width > budget {
            break;
        }
        end = index + ch.len_utf8();
    }
    while text[..end].width_cjk() > budget {
        end -= text[..end].chars().next_back().map_or(0, char::len_utf8);
    }
    format!("{}...", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::Progress;

    ///
    /// 進捗行を消したあとに診断を残し、次の行にバーを表示する。
    ///
    /// # 注記
    /// 複数の診断行、次ページの表示、確定時の改行を照合する。
    ///
    /// # 戻り値
    /// なし。診断とバーの行順が異なる場合は失敗する。
    ///
    #[test]
    fn diagnostics_move_progress_to_the_next_line() {
        let progress = Progress {
            total: 2, completed: 1, color: false, active: true, failed: false,
        };
        let diagnostics = "warning: example\ndetail: example\n";
        let frame = progress.format_frame("", diagnostics, 80, false);
        assert_eq!(frame, "\r\x1b[2Kwarning: example\r\n\
            detail: example\r\n[==========----------] 1/2");
        let next = progress.format_frame("/next", "", 80, false);
        assert_eq!(next, "\r\x1b[2K[==========----------] 1/2  /next");
        let stopped = progress.format_frame("", "error: example\n", 80, true);
        assert_eq!(stopped, "\r\x1b[2Kerror: example\r\n\
            [==========----------] 1/2\r\n");
    }
}
