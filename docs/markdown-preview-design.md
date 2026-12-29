# 組み込み Markdown プレビュー設計（Phase 1 MVP）

## 目的

tmado の Preview ペインで Markdown ファイルを読みやすく整形表示し、ソース表示との切り替えを提供する。
Phase 1 は外部依存の少ない MVP とし、Phase 2 / Phase 3 で見出しジャンプ、リンク操作、画像表示、CJK 対応の箱罫線テーブルなどを追加できる構造を用意する。

## 依存関係

- `pulldown-cmark = { version = "0.13", default-features = false }` を追加する。
- 純粋な Rust 実装で C 依存を持たず、Android (Termux) でも利用できる。
- 構文ハイライトは既存の `preview_service::highlight_with_default_sets_syntax` と共有済みの `SyntaxSet` / `ThemeSet` を再利用し、重複ロードしない。

## 設定

`[preview]` セクションに `markdown` キーを追加する。

```toml
[preview]
markdown = "rendered" # rendered | raw
```

- `MarkdownPreviewMode` は `Rendered`（既定）と `Raw`。
- serde では lowercase (`"rendered"` / `"raw"`) でシリアライズし、未知の値は設定エラーとして拒否する。
- `src/core/config_template.toml`、`tmado.toml.sample`、`README.md` に既定値と説明を反映する。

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

- `MarkdownHeading { line_index, level, title, slug }`: GitHub 風 slug（重複は `-1`, `-2`）を付与する。
- `MarkdownLink { line_index, col_start, col_end, label, target }`: ラベルの行内カラム範囲を記録する。
- `MarkdownImageRef { line_index, alt, target }`: 画像プレースホルダーの参照を記録する。
- `MarkdownRenderOptions { width, theme_color }`: 水平線の長さや将来の幅依存レイアウトに使う。

### Phase 1 の描画要素

- 見出し H1-H6: H1 はテーマ色 + BOLD + UNDERLINED とアクセント罫線、H2 は Cyan + BOLD、H3-H6 は BOLD と色分け。
- ブロック間は 1 行の空行を挟み、文書先頭や見出し / コードブロック / 表 / 水平線の直前に余分な空行を入れない。空見出しはプレースホルダー行を確保して `MarkdownHeading.line_index` を維持する。
- 段落、ソフトブレーク（空白）、ハードブレーク（改行）、Strong / Emphasis / Strikethrough のネストしたスタイルスタック。
- インラインコード: 専用前景色 + 背景 `Rgb(45, 45, 55)`。
- フェンス / インデントコードブロック: 任意の言語ヘッダー行（サニタイズ後に空なら省略）、左アクセントバー `│ `、既存 syntect ヘルパーによる構文ハイライト。ブロック引用内では `│ ` 引用プレフィックス、リスト内では深さに応じたインデントをコードの `│ ` の前に付与し、ヘッダー / 空コード / 本文で共通のプレフィックスを使う。
- 順序付き / 順不同リスト: 深さに応じたインデントと `•` / `◦` / `▪`、番号の右揃え、GFM タスクリスト `☑`（Green）/ `☐`（Gray）。リスト内のコードブロックが先頭ブロックの場合はマーカー行との間に余分な空行を入れない。
- 引用: ネスト深さに応じた `│ ` プレフィックス。引用直後の先頭ブロックでは余分な空行を入れず、同一引用内の段落間の空行は維持する。
- 水平線: `─` を `width.clamp(3, 80)` 文字。ブロック引用内では `│ ` を前置する。
- リンク: Cyan + UNDERLINED のラベル、URL がラベルと異なる場合は Dim の ` (url)` を付加。`col_start` / `col_end` は表示幅（`unicode_width`）で記録し、ラベル内の装飾・インラインコード・画像・ハードブレークもメタデータに反映する。
- 画像: `[Image: alt]`（alt が空なら target）のプレースホルダー。alt 内のテキスト / インラインコード / 改行は alt にのみ取り込み、本文へ重複出力しない。
- 表: Phase 1 は列幅を CJK 幅で揃えたパイプ区切りフォールバック（ヘッダーは Cyan + BOLD）。空列は最小幅 1 として区切りと揃え、ブロック引用内では `│ ` を前置する。Phase 2 で箱罫線テーブルへ拡張する。
- 制御文字サニタイズ: タブを 4 空白へ展開し、ASCII / Unicode 制御文字（ESC / BEL など）を除去して端末エスケープ注入を防ぐ。本文、見出しタイトル / slug、インライン / フェンスコードと言語ヘッダー、リンク / 画像のラベルと URL、表セル、HTML、脚注参照、各メタデータへ適用する。コード内の CRLF は LF へ正規化する。
- YAML フロントマターは描画しない。空入力・壊れた Markdown でもパニックしない。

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
- `MAX_SYNTAX_HIGHLIGHT_BYTES`（256 KiB）を超える入力は UI をブロックせずソース表示へフォールバックし、タイトルは `[Raw]` を表示する。この状態では `v` を押しても再描画しない。ワーカー障害などで描画ドキュメントが得られない場合も loading 完了後は `[Raw]` を表示する。
- `preview_service` が無いユニットテスト環境では `App` が同期的に `render_markdown` / 構文ハイライトを実行する。

## App / UI 統合

`App` は次を保持する。

- `preview_is_markdown: bool`
- `preview_markdown_mode: MarkdownPreviewMode`（初期値は `config.preview.markdown`）
- `preview_markdown_doc: Option<MarkdownDocument>`

`set_text_preview` はパスから Markdown を判定し、`Rendered` かつ 256 KiB 以下なら Markdown モードでワーカーへ依頼する。`Raw` または対象外は従来の構文ハイライトを使う。選択変更・画像・外部プレビュー・非テキストプレビューでは Markdown 状態をリセットする。

- Preview ペインで `v`（Ctrl / Alt なし）を押すと `Rendered` と `Raw` を切り替え、現在の `preview_content` でワーカーを再実行しつつスクロール位置を保持・クランプする。`toggle_markdown_preview_mode` は実際に切り替えた場合のみ `true` を返し、`v` はその場合だけ消費する。Edit モード、画像、外部プレビューア一致 / 待機 / プロンプト、256 KiB 超のソースフォールバック、現在パス無しでは何も切り替えず `v` も消費しない。現在パスの解決はモード変更前に行う。
- タイトルには `preview_is_markdown && Preview && !has_image_preview() && matched_previewer.is_none()` のときバッジを表示する。`Raw` モードまたは描画ドキュメントが利用できないソースフォールバック時は ` [Raw]`、`Rendered` で描画ドキュメントがある（または読み込み中で上限以下）場合は ` [MD]` とし、既存の幅省略ロジックに組み込む。幅省略の compact 表示は `<= usable` の完全一致でもバッジを残し、収まらない場合は段階的に省略して要求幅を超えない。
- `e` キーおよびダブルクリックによる Edit は Rendered / Raw のどちらでも通常のテキストファイルとして動作し、Edit タイトルには `[MD]` / `[Raw]` バッジを表示しない。
- 外部プレビューア `[[previewers]]` の優先順位は維持する。一致時（実行中・プレースホルダー・承認プロンプト）は組み込みバッジを表示せず、失敗・タイムアウト・ユーザー拒否時は `fallback_to_builtin_preview()` 経由で組み込み Markdown プレビューへ戻り `[MD]` を表示する。

## テスト

- `src/tui/markdown.rs`: 見出しと slug（Unicode / 重複衝突 / 句読点 / 大文字小文字展開）、ネスト強調、インラインコード、構文ハイライト付きコードブロック（未知 / 空言語、引用・リスト内）、余分な空行の抑制、空見出しの `line_index`、ネストリスト（順序付き / 順不同 / タスク混在）、引用（ネスト・リスト・表・水平線）、表示幅ベースのリンクカラムとハードブレーク / 画像入りラベル、画像 alt 抽出、制御文字除去（各要素・メタデータ・言語ヘッダー）、表の CJK / 空列幅揃え、CJK、空・壊れた入力、メタデータブロック。
- `src/core/config.rs`: `[preview] markdown` の既定値、`"rendered"` / `"raw"`、不正値拒否。
- `src/tui/preview_service.rs`: `request_id` / `path` / `mode` の完全なリクエスト同一性による superseded 判定、同一 ID で mode が異なるリクエストの置き換え、256 KiB 超リクエスト拒否。
- `src/tui/mod.rs`: Rendered 自動描画、`v` による切り替えと消費条件（Edit / 外部 / 上限超過 / 現在パス無しで no-op）、`[MD]` / `[Raw]` バッジ、タイトル幅省略と完全一致、256 KiB 超のソースフォールバックと `[Raw]`、ワーカー失敗フォールバック、他プレビュー種別・空ビューへの状態リセット、`preview.markdown = "raw"` 初期表示、外部プレビューア優先とフォールバック、編集導線。
- `tests/e2e.rs`: 一時ディレクトリの Markdown を PTY 上で開き、整形表示と `v` によるソース切り替えを確認する。

## Phase 2 / Phase 3 への拡張余地

- Phase 2: `headings` を使った目次・見出しジャンプ、`links` を使ったリンク先選択・オープン、`images` を使った画像プレビュー、CJK 幅を考慮した箱罫線テーブル。
- Phase 3: スクロール同期、折り返し済み行のカラム情報維持、インクリメンタル更新、テーマ連動の配色拡張。
