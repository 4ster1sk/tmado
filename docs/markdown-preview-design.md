# 組み込み Markdown プレビュー設計（Phase 2: Rich Markdown Viewer）

## 目的

tmado の Preview ペインで Markdown ファイルを読みやすく整形表示し、ソース表示との切り替え、CJK 幅を考慮した表・折り返し、見出しジャンプとアウトライン表示を提供する。
Phase 1 の MVP を土台に、Phase 2 で GFM テーブル、CJK 幅対応のプリラップ、リサイズ時のデバウンス再描画、見出しナビゲーション、Markdown Outline モーダルを追加した。Phase 3 でリンク操作、画像表示、インクリメンタル更新などを追加できる構造を維持する。

## 依存関係

- `pulldown-cmark = { version = "0.13", default-features = false }` を追加する。
- 純粋な Rust 実装で C 依存を持たず、Android (Termux) でも利用できる。
- 構文ハイライトは既存の `preview_service::highlight_with_default_sets_syntax` と共有済みの `SyntaxSet` / `ThemeSet` を再利用し、重複ロードしない。
- 表示幅の計測は `unicode-width`（`UnicodeWidthStr` / `UnicodeWidthChar`）を使う。

## 設定

`[preview]` セクションに `markdown` キーを追加する。

```toml
[preview]
markdown = "rendered" # rendered | raw
```

- `MarkdownPreviewMode` は `Rendered`（既定）と `Raw`。
- serde では lowercase (`"rendered"` / `"raw"`) でシリアライズし、未知の値は設定エラーとして拒否する。
- `src/core/config_template.toml`、`tmado.toml.sample`、`README.md` に既定値と説明を反映する。
- リサイズ再描画のデバウンス遅延は `PreviewService::set_markdown_delay_ms`（既定 20ms、テスト用に変更可能）で制御する。

## 対象拡張子

`is_markdown_path(path)` は `.md` / `.markdown` / `.mdown` / `.mkd` を大文字小文字を区別せずに判定する。

## レンダリングモデル

`src/tui/markdown.rs` の `render_markdown(content, options)` は `pulldown_cmark::Parser` を次の拡張付きで実行する。

- `ENABLE_TABLES`
- `ENABLE_STRIKETHROUGH`
- `ENABLE_TASKLISTS`
- `ENABLE_HEADING_ATTRIBUTES`
- `ENABLE_YAML_STYLE_METADATA_BLOCKS`

出力は Phase 2 / Phase 3 で利用する構造化データを含む `MarkdownDocument` とする。

```rust
pub struct MarkdownDocument {
    pub lines: Vec<Line<'static>>,
    pub headings: Vec<MarkdownHeading>,
    pub links: Vec<MarkdownLink>,
    pub images: Vec<MarkdownImageRef>,
    pub prewrapped: bool,
}
```

- `MarkdownHeading { line_index, level, title, slug }`: GitHub 風 slug（重複は `-1`, `-2`）を付与する。`line_index` は折り返し後の最初の行。
- `MarkdownLink { line_index, col_start, col_end, label, target }`: 折り返し後の実際の行と表示カラム範囲を記録する。
- `MarkdownImageRef { line_index, alt, target }`: 折り返し後のプレースホルダー開始行を記録する。
- `MarkdownRenderOptions { width, theme_color }`: 幅依存レイアウトと配色に使う。`width` は最小 1。
- `prewrapped: true`: すべての出力行が `options.width` に合わせて折り返し済みであることを示す。UI 側は Paragraph で二重折り返ししない。

### レンダリング要素

- 見出し H1-H6: H1 はテーマ色 + BOLD + UNDERLINED とアクセント罫線、H2 は Cyan + BOLD、H3-H6 は BOLD と色分け。幅に合わせて折り返し、ブロック引用内では継続行にも `│ ` を繰り返す。
- ブロック間は 1 行の空行を挟み、文書先頭や見出し / コードブロック / 表 / 水平線の直前に余分な空行を入れない。空見出しはプレースホルダー行を確保して `MarkdownHeading.line_index` を維持する。
- 段落、ソフトブレーク（空白）、ハードブレーク（改行）、Strong / Emphasis / Strikethrough のネストしたスタイルスタック。段落は単語境界を優先しつつ、CJK・長い単語は書記素クラスタ（結合文字・ZWJ・絵文字修飾を含む）単位で折り返す。
- インラインコード: 専用前景色 + 背景 `Rgb(45, 45, 55)`。
- フェンス / インデントコードブロック: 枠線ヘッダー（言語指定ありは `┌─ <lang> ────┐`、なしは `┌────────┐`）・左アクセントバー `│ `・下枠線 `└────────┘`、既存 syntect ヘルパーによる構文ハイライト（利用可能幅が 4 列未満の極狭幅では上下枠線を省略）。本文は幅に合わせて文字境界で分割し、継続行にも共通プレフィックスを付ける。ブロック引用内では `│ ` 引用プレフィックス、リスト内では深さに応じたインデントを枠・コードの `│ ` の前に付与する。
- 順序付き / 順不同リスト: 深さに応じたインデントと `•` / `◦` / `▪`、番号の右揃え、GFM タスクリスト `☑`（Green）/ `☐`（Gray）。折り返し継続行はマーカー幅（タスクマーカー含む）ぶんのハンギングインデントを維持する。
- 引用: ネスト深さに応じた `│ ` プレフィックス。折り返し継続行にも同じスタイルの `│ ` を繰り返す。引用直後の先頭ブロックでは余分な空行を入れず、同一引用内の段落間の空行は維持する。
- 水平線: 利用可能幅（コンテナプレフィックス差し引き後、最小 1）いっぱいの `─`。ブロック引用内では `│ ` を前置する。
- リンク: Cyan + UNDERLINED のラベル、URL がラベルと異なる場合は Dim の ` (url)` を付加。`col_start` / `col_end` は折り返し後の行内表示カラムとして記録し、ラベル内の装飾・インラインコード・画像・ハードブレークもメタデータに反映する。
- 画像: `[Image: alt]`（alt が空なら target）のプレースホルダー。alt 内のテキスト / インラインコード / 改行は alt にのみ取り込み、本文へ重複出力しない。
- 表（GFM）: `Tag::Table(alignments)` / `TableHead` / `TableRow` / `TableCell` をバッファし、セル内の Span スタイル（Bold / Italic / Code / Link / Strikethrough など）を保持する。
  - 表示幅は `UnicodeWidthStr` で計測し、CJK 幅・結合文字・絵文字を正しく扱う。
  - `┌─┬─┐` / `├─┼─┤` / `└─┴─┘` / `│` の箱罫線で描画し、ヘッダー行は Cyan + BOLD、列は Left / Center / Right に揃える。
  - 合計幅が利用可能幅（ブロック引用 / リストのプレフィックスを差し引き後）を超える場合は、広い列を比例縮小して最小列幅 3 を確保し、セル内容を複数行に折り返す。Span スタイルと CJK 文字境界を保持し、列幅を超えない。
  - 利用可能幅が狭い場合（24 未満、または全列を最小幅 3 + 罫線で収められない場合）は、行ごとにヘッダーをキーとした縦型のカード表示（`│ Header: Value │`）へ劣化する。極端に狭い幅でもパニックせず、幅 1 では文字を省略記号へ置き換える。
- YAML フロントマター: `Tag::MetadataBlock(YamlStyle)` を `Frontmatter` 見出し付きの Dim な箱罫線メタデータブロックとして描画する。キーは太字 + Dim、値は Dim。狭い幅では見出しを省略し、内容を折り返す。
- 制御文字サニタイズ: タブを 4 空白へ展開し、ASCII / Unicode 制御文字（ESC / BEL など）を除去して端末エスケープ注入を防ぐ。本文、見出しタイトル / slug、インライン / フェンスコードと言語ヘッダー、リンク / 画像のラベルと URL、表セル、HTML、脚注参照、各メタデータへ適用する。コード内の CRLF は LF へ正規化する。
- 空入力・壊れた Markdown でもパニックしない。

## 非同期ワーカーとイベント

`HighlightRequest` は `TextPreviewMode` を持ち、構文ハイライトと Markdown レンダリングを同じワーカーで扱う。

```rust
pub enum TextPreviewMode {
    Syntax { syntax: Option<String> },
    Markdown { width: u16, theme_color: Color },
}
```

- `run_highlight_worker` は mode に応じて `highlight_with_default_sets_syntax` または `render_markdown` を `spawn_blocking` で実行する。
- Markdown の結果は `BackendEvent::PreviewMarkdownRendered { request_id, path, width, document }` で返す。
- `request_highlight` の dedup は `request_id` / `path` / `mode` を比較し、ワーカーの superseded 判定も同じ完全なリクエスト同一性で行う。同一 `request_id` でも `mode` や `path` が異なる古い結果は破棄する。
- 幅リサイズによる Markdown 再描画（同一 `request_id` / `path` / 内容で width だけが異なる要求）は、`set_markdown_delay_ms`（既定 20ms）の末尾デバウンスでまとめる。初回読み込み・選択変更・モード切替・内容変更は遅延させず即時実行する。デバウンス待機中に新しい要求が来た場合は待機窓をリセットし、最後の要求だけを実行する。処理中に新しい要求が来た場合は古い結果を破棄する。
- `MAX_SYNTAX_HIGHLIGHT_BYTES`（256 KiB）を超える入力は UI をブロックせずソース表示へフォールバックし、タイトルは `[Raw]` を表示する。この状態では `v` を押しても再描画しない。ワーカー障害などで描画ドキュメントが得られない場合も loading 完了後は `[Raw]` を表示する。
- `preview_service` が無いユニットテスト環境では `App` が同期的に `render_markdown` / 構文ハイライトを実行する。

## App / UI 統合

`App` は次を保持する。

- `preview_is_markdown: bool`
- `preview_markdown_mode: MarkdownPreviewMode`（初期値は `config.preview.markdown`）
- `preview_markdown_doc: Option<MarkdownDocument>`
- `preview_markdown_width: Option<u16>`（直近に描画した Markdown の幅）
- `preview_markdown_pending_width: Option<u16>`（リサイズ再描画の要求幅）
- `show_markdown_outline: bool` / `markdown_outline_selected: usize`

`set_text_preview` はパスから Markdown を判定し、`Rendered` かつ 256 KiB 以下なら Markdown モードでワーカーへ依頼する。`Raw` または対象外は従来の構文ハイライトを使う。選択変更・画像・外部プレビュー・非テキストプレビューでは Markdown 状態と Outline をリセットする。

- Preview ペインで `v`（Ctrl / Alt なし）を押すと `Rendered` と `Raw` を切り替え、現在の `preview_content` でワーカーを再実行しつつスクロール位置を保持・クランプする。`toggle_markdown_preview_mode` は実際に切り替えた場合のみ `true` を返し、`v` はその場合だけ消費する。Edit モード、画像、外部プレビューア一致 / 待機 / プロンプト、256 KiB 超のソースフォールバック、現在パス無しでは何も切り替えず `v` も消費しない。現在パスの解決はモード変更前に行う。Raw への切替時は Outline を閉じる。
- タイトルには `preview_is_markdown && Preview && !has_image_preview() && matched_previewer.is_none()` のときバッジを表示する。`Raw` モードまたは描画ドキュメントが利用できないソースフォールバック時は ` [Raw]`、`Rendered` で描画ドキュメントがある（または読み込み中で上限以下）場合は ` [MD]` とし、既存の幅省略ロジックに組み込む。幅省略の compact 表示は `<= usable` の完全一致でもバッジを残し、収まらない場合は段階的に省略して要求幅を超えない。
- `e` キーおよびダブルクリックによる Edit は Rendered / Raw のどちらでも通常のテキストファイルとして動作し、Edit タイトルには `[MD]` / `[Raw]` バッジを表示しない。
- 外部プレビューア `[[previewers]]` の優先順位は維持する。一致時（実行中・プレースホルダー・承認プロンプト）は組み込みバッジを表示せず、失敗・タイムアウト・ユーザー拒否時は `fallback_to_builtin_preview()` 経由で組み込み Markdown プレビューへ戻り `[MD]` を表示する。

### 安定したスクロールバー幅とリサイズ再描画

- プリラップ済み Markdown の描画幅は `inner_width > 1 ? inner_width - 1 : inner_width.max(1)` で決定的に算出し、スクロールバーの有無で幅が揺れて再描画ループになるのを防ぐ。スクロールバーは常に予約した右端 1 列に描画する。
- `preview_markdown_doc.prewrapped == true` のとき、`preview_paragraph()` は `Paragraph::wrap` を付けず、総行数は `preview_lines.len()` を直接使う。
- `render_preview_pane` は Rendered Markdown 表示中に目標幅が `preview_markdown_width` と異なり、`preview_markdown_pending_width` とも異なる場合、現在の `preview_lines` を消さずに非同期の再描画を要求する（ちらつき防止）。
- リサイズ結果の `apply_markdown_rendered` は、同一 `request_id` / `path` で `preview_markdown_doc` が既に存在した場合、`old_scroll / old_max_scroll * new_max_scroll` でスクロール比率を近似保持し、新しい最大スクロールへクランプする。初回描画は従来どおりクランプのみ。`Rendered` 以外のモード、`pending_width` 不一致、pending が無いのに直近描画幅と異なる古い結果は無視し、ドキュメント・スクロール・pending / loading を変更しない。
- 同期実行（テスト環境など `preview_service` なし）では `request_markdown_resize` が同じ比率保持で即時再描画する。
- 幅計算では引用・リスト・コード・表・フロントマターのプレフィックスを表示幅で切り詰め、狭幅や深いネストでもすべての行を目標幅以内に収める。

### 見出しナビゲーションと Markdown Outline

- `markdown_preview_active()` は `preview_is_markdown && mode == Rendered && Preview ペイン && !has_image_preview() && external_preview_state.is_none() && matched_previewer.is_none()` のときだけ真となり、見出しジャンプ・Outline・リサイズ要求・Preview の `]` / `[` / `o` キーは非アクティブ時には何もせず `Message::None` を返す（Outline は「No headings」も通知しない）。
- Rendered Markdown 表示中、Preview で `]` / `[` を押すと `jump_markdown_heading(forward)` を呼び、現在スクロールより厳密に下 / 上の最も近い見出し行へジャンプする（最大スクロールへクランプ）。移動先が無い場合や範囲外は何もしない。
- `o` で `open_markdown_outline()` を呼ぶ。Rendered Markdown で見出しが 1 つ以上あれば Outline モーダルを開き、見出しが 0 なら Info 通知「No headings in this document」を表示する。Raw 切替や選択・ビュー変更で自動的に閉じる。
- `InputLayer::MarkdownOutline` を追加し、`modal_overlay_open` / `modal_overlay_hides_image_preview` / `active_input_layer` に含める。画像プレビューは Outline 表示中は隠し、閉じると再描画する。
- `src/tui/components/markdown_outline.rs`:
  - `popup_bounds` / `centered_rect_in` / `Clear`、タイトル ` Outline `、Cyan 枠、`[x]` 閉じるボタン、スクロール可能時の `render_scroll_indicator`。
  - 見出しを `(level - 1) * 2` のインデント + `H1` / `H2` ... バッジ + 省略タイトルで表示し、現在の `preview_scroll` に最も近い見出しを初期選択としてハイライトする。狭幅ではインデント・バッジ・タイトルを内部幅に収まるよう切り詰める。
  - キーボード: Up / Down、PageUp / PageDown、Home / End、Enter（選択見出しへジャンプして閉じる）、Esc / `o` / `q`（閉じる）。Up / Down / PageUp / PageDown は `reverse_scroll` に従う。
  - マウス: `[x]` クリックで閉じる、行クリックで選択、同一行のダブルクリックでジャンプして閉じる、外側クリックでは閉じない、ホイールでリスト選択をスクロール（`reverse_scroll` に従う）。

## テスト

- `src/tui/markdown.rs`: 見出しと slug（Unicode / 重複衝突 / 句読点 / 大文字小文字展開）、ネスト強調、インラインコード、構文ハイライト付きコードブロック（未知 / 空言語、引用・リスト内）、余分な空行の抑制、空見出しの `line_index`、ネストリスト（順序付き / 順不同 / タスク混在）、引用（ネスト・リスト・表・水平線）、表示幅ベースのリンクカラムとハードブレーク / 画像入りラベル、画像 alt 抽出、制御文字除去（各要素・メタデータ・言語ヘッダー）、表の CJK / 空列幅揃え、CJK、空・壊れた入力、メタデータブロック。
  - Phase 2 追加: GFM 表の Left / Center / Right 揃え・スタイル付きセル・CJK 幅、比例縮小と複数行セル折り返し、狭幅カードフォールバック（24 未満・幅 10 / 8 / 5 / 1）、YAML フロントマターの枠付き描画と狭幅、段落のプリラップ、引用の `│ ` 繰り返し、ネストリストのハンギングインデント、折り返し後の見出し / リンク / 画像インデックス。
- `src/core/config.rs`: `[preview] markdown` の既定値、`"rendered"` / `"raw"`、不正値拒否。
- `src/tui/preview_service.rs`: `request_id` / `path` / `mode` の完全なリクエスト同一性による superseded 判定、同一 ID で mode が異なるリクエストの置き換え、256 KiB 超リクエスト拒否、Markdown 初回即時 + 幅リサイズのデバウンス統合。
- `src/tui/mod.rs`: Rendered 自動描画、`v` による切り替えと消費条件（Edit / 外部 / 上限超過 / 現在パス無しで no-op）、`[MD]` / `[Raw]` バッジ、タイトル幅省略と完全一致、256 KiB 超のソースフォールバックと `[Raw]`、ワーカー失敗フォールバック、他プレビュー種別・空ビューへの状態リセット、`preview.markdown = "raw"` 初期表示、外部プレビューア優先とフォールバック、編集導線。
  - Phase 2 追加: 幅変更のデバウンス再描画・ちらつきなし・スクロール比率保持とクランプ、`]` / `[` の見出しジャンプと境界、`o` の Outline 表示 / 見出しなし通知、キーボード操作と Enter ジャンプ、Esc / `[x]` で閉じる、外側クリックで閉じないこと、`InputLayer::MarkdownOutline`。
- `tests/e2e.rs`: 一時ディレクトリの Markdown を PTY 上で開き、整形表示と `v` によるソース切り替えを確認する。

## Phase 3 への拡張余地

- Phase 3: リンク先選択・オープン、画像プレビュー、スクロール同期、折り返し済み行のカラム情報維持、インクリメンタル更新、テーマ連動の配色拡張。
