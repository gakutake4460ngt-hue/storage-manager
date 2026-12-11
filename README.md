# storage-manager

Rust製のプログラマー向けTUIストレージアナライザーです。btop風の画面で、ファイルごとの容量、フォルダが内包する合計容量、プロジェクトごとのストレージ圧迫率を確認できます。

## 特徴

- ファイル・ディレクトリの再帰的な容量表示
- 実際の割当ディスクブロックベースの容量計測
- `--logical` による論理ファイルサイズ表示
- symlinkを辿らない安全な走査
- hardlinkの二重計上防止
- macOSでは `getattrlistbulk()` を使った高速メタデータ取得
- 巨大ディレクトリでも描画範囲だけを描画するviewport方式
- プロジェクトマニフェストとフレームワークの自動検出
- `node_modules`、`target`、`dist`、`build` などの生成物割合表示

## インストール

### GitHub Releaseを使う方法

現在のrelease assetはmacOS arm64向けです。

```bash
gh release download v0.1.0 \
  --repo gakutake4460ngt-hue/storage-manager \
  --pattern 'storage-manager-v0.1.0-aarch64-apple-darwin.tar.gz*'

tar xzf storage-manager-v0.1.0-aarch64-apple-darwin.tar.gz
./storage-manager --help
```

SHA-256:

```text
e89285f07dc8862b2e94d14b770c0311e8d231202d5f18f68fabd5406ecd5dc2
```

### Cargoでインストールする方法

Rust toolchainが必要です。

```bash
git clone https://github.com/gakutake4460ngt-hue/storage-manager.git
cd storage-manager
cargo install --path . --locked
```

インストール後は次のように起動できます。

```bash
storage-manager
```

## 使い方

カレントディレクトリをスキャンします。

```bash
storage-manager
```

対象ディレクトリを指定します。

```bash
storage-manager ~/projects
```

論理ファイルサイズで表示します。

```bash
storage-manager --logical ~/projects
```

releaseビルドを直接実行する場合:

```bash
cargo run --release -- ~/projects
```

## キー操作

| キー | 操作 |
| --- | --- |
| `q` / `Esc` | 終了 |
| `Tab` | ファイル一覧とプロジェクト一覧を切り替え |
| `↑` / `k` | 選択を上へ移動 |
| `↓` / `j` | 選択を下へ移動 |
| `Enter` / `→` / `l` | ディレクトリを開く、またはプロジェクト位置へ移動 |
| `←` / `h` / `Backspace` | 親ディレクトリへ戻る |
| `r` | 再スキャン |
| `s` | size / name / typeソートを切り替え |
| `.` | hiddenファイルの表示を切り替え |

## 表示内容

### Files

- 使用率バー
- ファイル・ディレクトリの容量
- 現在ディレクトリ内での割合
- 種別
- 名前

ディレクトリの容量は、配下のファイルとサブディレクトリを再帰的に含みます。

### Projects

- `root%`: スキャン対象全体に占めるプロジェクトの割合
- `art%`: プロジェクト内で生成物・依存物が占める割合
- プロジェクトサイズ
- プロジェクトパス

詳細paneには、エコシステム、フレームワーク、検出マニフェスト、生成物サイズ、直下で大きいエントリを表示します。

## プロジェクト検出

主な検出マニフェスト:

- Node.js: `package.json`
- Rust: `Cargo.toml`
- Go: `go.mod`
- Python: `pyproject.toml`, `requirements.txt`
- Ruby: `Gemfile`
- PHP: `composer.json`
- JVM: `pom.xml`, `build.gradle`, `build.gradle.kts`
- .NET: `*.csproj`
- Swift: `Package.swift`
- Dart / Flutter: `pubspec.yaml`

依存パッケージが大量に含まれる `node_modules` などの配下は、プロジェクト検出から除外しつつ、容量自体は通常通り集計します。

## 性能面の設計

- macOSでは `getattrlistbulk()` を使い、ファイルごとの個別`stat`を削減
- それ以外の環境では `read_dir` と `symlink_metadata` によるportableな走査にfallback
- 画面に見える行だけを描画
- ソート済み一覧をキャッシュ
- キーリピート時の入力イベントをバッチ処理
- スキャン完了後のアイドル再描画を停止

## 開発

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release --locked
```

性能計測用のignored test:

```bash
cargo test --release benchmark_scanner_bulk_against_portable -- --ignored --nocapture
cargo test --release benchmark_large_directory_rendering -- --ignored --nocapture
```

## 動作確認環境

- macOS arm64

他のUnix環境でもportable scannerで動作する設計ですが、現時点ではmacOS arm64を中心に確認しています。
