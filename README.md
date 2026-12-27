# Oleaph

速さも信頼も、データごとに選べるデータベースと、その上で動くサービス。

Oleaph(オリーフ)は Gleaph の G を閉じて円にした名前で、P2P のノードの輪と、
すべてのデータモデルを包む円を表す。Oleaph はネットワークとエコシステム全体、
Oleaph DB はそのデータベース本体を指す。

独立した運営者が P2P で動かすマルチモデルデータベースを土台にする(作業中)。

## サービス

土台は Oleaph DB で、ほかの 5 つはその上で動き、状態を名前空間に置く。

| サービス | 役割 | 状態 |
| --- | --- | --- |
| **Oleaph DB** | KV とグラフのデータベース。Redis クライアント、GQL、SQL、TypeScript・Python・Rust から使う | 動く。PostgreSQL クライアントの入口は作業中 |
| **Oleaph Apps** | 呼ばれたときに動くバックエンド。JavaScript か Rust で書き、HTTP と WebSocket で呼ぶ([使い方](#アプリを-http-で呼ぶ)) | 動く |
| **Oleaph Daemons** | 動き続けるプログラム。書き換えていない Discord・Telegram・Twitch の bot と Slack アプリを動かし、機械が落ちても続ける([使い方](#常駐プログラムを動かす)) | 動く。CFT だけ |
| **Oleaph Storage** | S3 互換のファイル置き場(`oleaph run --s3`) | 動く。失われた複製の修復は作業中 |
| **Oleaph Search** | 日本語と英語の全文検索。1 台で起動し、JSON の文書を入れて HTTP で探す([使い方](#検索だけを単独で使う)) | 動く。絞り込みと鍵は作業中。Oleaph DB の表やグラフにつなぐのはこれから |
| **Oleaph Front** | Web サイトを配る(ISR) | 設計中。動くものはまだない |

だれをどこまで信頼するかを名前空間ごとに選ぶ([名前空間](#名前空間))。Daemons は、今は CFT の
名前空間だけで動く。

| 選択 | 特徴 | 信頼するもの |
| --- | --- | --- |
| **CFT** | 速い。過半数のノードが動いていれば止まらない | 1 人の運営者 |
| **BFT** | 運営者の 3 分の 1 未満が不正をしても、正しさを保つ | 運営者の 3 分の 2 より多く |

## 今の段階

現在は Phase 4(シャード分割)。

- Phase 0: 単一ノードの Memory-first Storage(KV)、独自の追記型 WAL
  (group commit、fsync、破損末尾の検出と切り詰め)、Snapshot + WAL 再生による
  クラッシュ復旧。
- Phase 1: Raft による単一シャード 3 ノード複製(fsync 後にだけ数える
  quorum commit、リーダー選出、ログ追従、スナップショット転送)と、署名付き WAL
  (各レコードが直前レコードのダイジェストを持ち、同期ごとに ML-DSA-65 と Ed25519 の合成署名、
  名前空間が選べば Ed25519 署名を持つハッシュチェーン)。
  決定論的シミュレーションで遅延・消失・重複・分断・クラッシュ・電源断(同期していない
  書き込みとディレクトリの変更を失う)・再起動を注入して検証する。
- Phase 2: 実ネットワーク。QUIC の永続接続でRaft RPC・ログ複製・スナップショット転送を
  独自バイナリ符号化で流し、TLS 1.3 の Raw Public Key(ML-DSA-65)で相互認証する。
  メンバー変更は learner として追いつかせてから voter に昇格し、ノード除去もできる。
  QUIC とシミュレーションは同じ `oleaph_raft::Transport` 境界で差し替わる。
- Phase 3: MVCC と単一シャードの直列化可能なトランザクション。各コマンドは版
  (単一ノードでは LSN、レプリカでは Raft エントリの index)で適用され、各キーは
  保持期間(既定 4096 版)ぶんの履歴を持つ。トランザクションは 1 つの版を読み、
  読んだキーと走査した範囲を記録し、書き込みを 1 つのログエントリとして提出する。
  エントリを適用する時点で「読んだ版より後に、読んだものへの書き込みがあったか」を
  検査して commit か abort を決める(楽観的並行性制御)。検査は適用側で行うので、
  どのレプリカもどの復旧も同じ判断になる。
- Phase 4(進行中): キー範囲によるシャード分割(multi-Raft)。シャードはキー範囲
  `[start, end)` とエポックを持ち、それぞれが独立した Raft グループになる。分割は
  ログエントリとして合意され、適用時に状態を分割キーで切り分け、右半分を新シャードの
  最初のスナップショット(シード)として永続化する。新シャードは同じメンバーで選挙を
  始め、版(Raft index)は分割点から続く。分割を逃したノードは新シャード宛ての
  メッセージを受けて空のレプリカを開き、リーダーからスナップショットを受け取る。
  範囲外のキーへのコマンドは適用時に `Misrouted` で現在のシャード記述子を返し、
  クライアントはそれで経路を引き直す。
  メタシャード `s0`(TiKV の PD、ICP のレジストリに相当)はクラスタ創設時に同じ
  投票者で作られる分割されない Raft グループで、新シャードの ID 割り当て(トランザクション
  で `next` を進めるので再利用されない)と、全シャードの配置(範囲・エポック・レプリカ・
  メンバー変更のログ位置)の登録簿を持つ。配置の報告は(エポック, メンバー変更位置)が
  新しいときだけ記録されるので、遅延・重複・順不同で届いてよい。クライアントは登録簿が
  キー空間を隙間なく覆うとき、その地図で経路を引く。レプリカの移動は学習者として追加 →
  追いついたら昇格 → 移動元を外す、の順。
  シャード横断トランザクションは Percolator 型の二相コミット。クライアント(調整役)は
  各シャードをそのリーダーが適用した版で読み、シャードごとに下書きを持つ。commit では
  まず各シャードに `Prepare` を送る。シャードは適用時に読んだものを検査し(Phase 3 と
  同じ楽観的検査)、他の準備中トランザクションのロックとぶつからなければ書き込みを
  保留して、読んだキー・書くキー・走査した範囲をロックする。次に最初に書くキーの
  シャード(プライマリ)へ `Decide` を送り、そこでの決定が commit 点になる。他の
  シャードにはその後で伝える。各シャードは決定を記録するので、同じ決定を何度
  伝えてもよく、遅れて届いた `Prepare` は何もロックしない。調整役が途中で倒れて
  残ったロックは、プライマリに問い合わせ(決まっていなければそこで abort して)
  解決する。準備中のトランザクションがあるシャードは分割を拒む。
  調整役は各 `Prepare` に期限(調整役どうしが共有する時計のミリ秒)を書き、ロックは
  それを持つ。期限を過ぎたロックに出会った書き込み・トランザクション(と settle)は、
  そのトランザクションをプライマリで解決してから進む。シャードは期限を保持して返す
  だけで、適用時に時計を読まないので、どのレプリカも同じ判断になる。時計のずれは
  解決が早すぎる(abort になる)か遅すぎる(ロックが長引く)だけで、結果はプライマリが
  決める。
  メタシャードへの呼び出し(ID 割り当て・配置の報告・登録簿の読み出し)はどのノードからでも
  できる。ノードはメタシャードのリーダーへ QUIC で呼び出しを送り、相手がリーダーでなければ
  返ってきたリーダーの手がかりを辿る。各ノードは 2 秒ごとに、自分が率いるシャードの配置を
  報告する。
  決定記録は二段階で回収する。まず全シャードに柵(期限の地平)を立てる。柵を立てた
  シャードは、期限が柵より前のトランザクションの準備と、知らない決定を以後すべて拒む。
  柵より前のロックが残っていれば、プライマリで解決してから柵を立てる。全シャードに
  柵が立った後で、期限が柵より前の決定記録を各シャードが消す。こうすると、消した
  記録を問い合わせに来る者も、遅れて届いた準備が鍵をロックし直すこともない。

| crate | 役割 |
| --- | --- |
| `crates/codec` | 共通のバイナリ符号化(`Reader`、ファイル枠 `Format`) |
| `crates/crypto` | 署名鍵と署名。どれもアルゴリズム(`Algorithm`: Ed25519・ECDSA・ML-DSA-65/87・ML-DSA-65 と Ed25519 の合成・SLH-DSA)の識別子を持ち、用途ごとに耐量子の方式へ移す。`NodeSecret` から用途(`KeyPurpose`)ごとの鍵を導出 |
| `crates/disk/wal` | 追記型 WAL。チェックサム版と署名版 |
| `crates/disk/pages` | 4 KiB ページの記憶域: 書き換えたページをメモリに溜め、チェックポイントごとに不変の overlay ファイルへ書き、溜まった overlay を裏でベースへ畳む。読みはメモリ、overlay(新しい順)、ベースの順に探す |
| `crates/disk/pieces` | Oleaph Storage の塊を片に分ける符号(Reed–Solomon): `k` 片に切り、予備を `m` 片作る(合わせて 255 片まで)。どの `k` 片からでも塊を戻せる。表も `unsafe` も使わず、コンパイラがベクトル命令にする |
| `crates/disk/field` | 状態の木の葉をディスクに置くファイル: 鍵の範囲ごとに、値とハッシュを木の一部(数 KiB)ずつまとめて書き、書いた後は変えない。木の根は切り分け方に依らない |
| `crates/disk/vault` | ファイルを丸ごと置いて読む場所の境界 `Vault`(復元用の記録やバケットの写しの置き場)と、ディレクトリの実装 |
| `crates/disk/filecoin` | Filecoin の事業者にファイルを預ける置き場(`oleaph-filecoin`)。ファイルの番号(PieceCID)の計算、支払う人の署名(EIP-712)、事業者のサーバーとチェーンへの問い合わせを持つ。ファイル名はファイルの先頭に書き、チェーンには 32 件までまとめて登録する |
| `crates/storage` | 版付きの状態、トランザクション(二相コミットの準備と決定を含む)、キー範囲 `Span`、group commit、スナップショット、`Db` |
| `crates/shard` | シャード記述子(ID・範囲・エポック)、分割、`ShardMap`、シャードの状態 |
| `crates/consensus` | 合意層の境界(BFT 委員会で何台が揃えばよいかを数える `Tolerance` を含む。Verus がすべての委員会の大きさについて証明する): `Replicated`・`Transaction`(上位層が見るレプリカ)、`NodeId`・`Peer`・`Role`・`Members`。今は Raft が実装し、将来は BFT に差し替える |
| `crates/meta` | メタシャード: シャード ID の割り当て、配置の登録簿 `Registry`、配置の報告。合意層には `Replicated` 越しにだけ触れる |
| `crates/access/client` | クライアント: 通信形式(`Request`・`Call`・`Reply`)とノード側の `answer`、シャード地図とリーダー追従で経路を決める `Client`、1 シャードで済む読み書きを二相コミットなしで送る `Direct`(書き込みはログに 1 コマンド)、シャード横断トランザクションの調整役 `Coordinator` と決定の回収 `Collector`(`Shards` 越しに動くので sim も同じコードを使う) |
| `crates/access/data` | 型つきのキーと値の並び: `Map<K, V>`(接頭辞と、順序を保つキーの符号化、整数は Redis と同じ 10 進)。グラフの頂点ごとの中身は、頂点と同じシャードに乗る `Beside<V>` と、プロパティを 1 つの値にまとめる `Record`。クライアントと Wasm 手続きが同じ並びを使う。データベースのどの crate にも依存しない |
| `crates/access/sdk` | 型つきのデータ API: 名前空間つきの `Map<K, V>` と、往復数を型で示す読み書き `Db`(`get`・`range`・`write(Batch)`・`run(Guarded)` は 1 往復、`change` は 2 往復)。`Graph` は、プログラムが自分で番号を付けたラベルとプロパティ(32768 未満)のグラフを読み書きする。名前に配った番号のものは変えられない。頂点を消すと、GQL が横に置いたレコードと索引の項も消える |
| `crates/access/charter` | charter の読み書き: BFT シャードの始まり方を書いたファイル。ノードもクライアントも同じ読み方をする |
| `crates/access/join` | クライアントがクラスタに加わる手順: 秘密鍵、最初に聞くノード、信じる charter から、今の委員会までたどる。ノードのコマンドと他の言語のドライバが同じコードを使う |
| `crates/access/driver` | 他の言語のドライバが共有する部品(`oleaph-driver`): クラスタへの参加から KV・グラフ・GQL の呼び出しまでを、バイト列を受けてバイト列で答える形にまとめる。失敗の種類の名前もここで決める |
| `crates/access/napi` | TypeScript のドライバ `@oleaph/client`(Node.js): `oleaph-driver` を Node-API で呼ぶ。キーと値の並びは TypeScript 側(`crates/access/data/js` の `@oleaph/data`)が決めるので、境界を越えるのはバイト列だけ |
| `crates/access/python` | Python のドライバ `oleaph`(asyncio): `oleaph-driver` を PyO3 で呼ぶ。終わった呼び出しの答えは、イベントループのスレッドがまとめて受け取る |
| `crates/access/gql` | GQL と SQL の解析から答えまで(`oleaph-gql`)。構文解析と計画は [leaph](https://github.com/perforate-org/leaph) に任せ、計画をグラフの上で 1 段ずつ動かす。グラフの読み方は trait `Graph` で受け取るので、シャードにもクライアントにも依存しない。グラフを変える問い合わせは、元のグラフの上に変更を重ねて実行し、最後に何を変えるかを言うだけで、確定は呼び手がする。`MERGE` は、行ごとの照合を先に済ませてから、合わなかった行の分を 1 度だけ作る。最短路・式の中の問い合わせはまだ断る。辺のプロパティは、辺が出る側の頂点の横にレコードとして置き、辺には 8 バイトの番号だけを持たせる。プロパティのない辺は何も持たない。名前と番号の対応 `Catalog` もここにある。配る番号は 32768 以上で、一度付いた番号は変わらない。辺のラベルには 2 つずつ配り、プロパティのない辺とある辺を分ける。索引もここで決める: 項の並び、頂点や辺が変わるとどの項が変わるか、いつ信じてよいか(`Indexes`)。SQL で宣言した表(`Tables`)もここにあり、GQL と SQL のどちらの書き込みも、終わりに表と突き合わせる。値が決まっている条件は索引で探し、経路は索引で探せる端から辿る。変更の中身だけを `Outline` にして渡すと、受け取った側が今のグラフの上で同じ変更を作り直すので、アプリの言うことをそのまま信じなくて済む |
| `crates/access/gql/grants` | 名前空間のグラフの何をだれに見せるか(`oleaph-grants`): `GRANT` と `REVOKE` が変える許しの一覧と、名前空間の中での並び。クライアント側の問い合わせも、App の中の問い合わせも、同じ一覧で答える |
| `crates/access/query` | 名前空間への問い合わせ(`oleaph-query`)。`Queries::gql` と `Queries::sql` は、どのシャードにあるグラフにも、1 つの時点の答えを返し、変更は、読んだものが確定のときにも同じなら全部のシャードで一度に確定する。`Queries::all` は、いくつかの問い合わせを順に実行して 1 つの取引にする。GQL を書かないプログラムには、名前でグラフを読み書きする文を `Statement` が組み立てる(頂点と辺の追加・削除・変更、隣・数・多段の辿り)。`Queries::read_at` は過去の時点で読む。CFT の名前空間を変える問い合わせは、読むもののあるシャードのリーダーのノードに送り、そこで実行して確定するので、呼び手からは 1 往復で済む。返事を失ったときは、取引の決着を確かめてからやり直すので、変更が 2 度起きることはない。`Catalog` は名前空間の中の 1 つのキーにある(`Catalogs`)。型つきグラフの番号にも後から名前を付けられる。索引を作る・消す文もここで進める。みなが読み書きしている間に、小さい取引に分けて埋める(`specs/indexes`)。表の宣言・変更・削除も同じように進める(`Tabling`、`specs/tables`) |
| `crates/access/lenticel` | 常駐プログラム(Discord bot など)の状態の置き場(`oleaph-lenticel`): [Lenticel](https://github.com/wiyota/lenticel) の `PlotStore` を 1 つのスロットのキーで実装する。どの書き込みも、今の持ち主の世代かを適用時に確かめるスクリプト 1 つなので、別のノードの runner が引き継いだあとに古い runner の書き込みは通らない。どの runner が動かすかは、同じスロットの期限つきのキー(`Lease`)で決める |
| `crates/procedures/lua` | Redis 互換の Lua スクリプト(`EVAL`・`FUNCTION`、Lua 5.1): シャードが呼び出しを適用するときに全レプリカで同じように実行する |
| `crates/procedures/wasm` | Wasm の手続き: WIT の `oleaph:db` world(`wit/db.wit`)のコンポーネントを、呼び出しごとに新しいインスタンスで、シャードが適用するときに全レプリカで実行する。燃料で命令を数え、NaN は正規化、時計はシャードのもの。宣言したキー接頭辞の下だけを読み書きでき、本体はシャードがキーの外に持つ。アプリが持ち歩く GQL と SQL の実行器は、中身ごとに 1 度だけコンパイルし、問い合わせた呼び出しの中で、その燃料で動かす。グラフを変える問い合わせでは、実行器が言うのは何を書くかだけで、辺の番号、索引の項、ほかと重なってはいけない値の確認は、ホストが今のグラフから決める |
| `crates/procedures/web` | HTTP の要求がアプリのどの呼び出しになるか(`oleaph-web`)と、要求に署名した本人がその呼び出しを頼んだかの検査。要求を受けたノードと、BFT 委員会のメンバーが同じ読み方をするための定義 |
| `crates/procedures/guest` | Rust で手続きを書くための crate(`oleaph-procedure`): クライアントと同じ並びの `Map` を `Query`(読むだけ)と `Update`(書きもする)で扱い、`procedures!` で Wasm コンポーネントとして書き出す。機能 `gql` を付けると、`Query::gql` で名前空間のグラフに GQL で問い合わせ、`Update::gql` で変えることもできる。索引があれば、アプリからの問い合わせも索引で探す。実行器は手続きと同じ Wasm の中で動くので、どのレプリカでも同じ答えになり、呼び出しの燃料で数える |
| `crates/procedures/engine` | GQL の実行器を 1 つの Wasm コンポーネントにしたもの(`oleaph-engine`)。実行器を自分の中に組み込めない言語のアプリが、自分のコンポーネントのカスタムセクション `oleaph:gql` に入れて持ち歩く。`build.sh` で作る |
| `crates/access/http` | HTTP の入口(`oleaph-http`): `/<名前空間>/<アプリ>/<手続き>` への要求をアプリの手続きの呼び出しにする。`GET` は読むだけ、他は書く。手続きが失敗すれば 422。アプリの outcall を送る送り手(`Sender`)も持つ |
| `crates/access/doors/search` | 単独で動く検索エンジンの HTTP の入口(`oleaph-search`)。文書を入れる・読む・消す・探す要求を読み、置き場(`Shelf`)に渡す。ブラウザのページからの要求は断る |
| `crates/access/system` | PostgreSQL のシステム表に答える(`oleaph-system`)。`pg_catalog` と `information_schema` の行を、カタログと接続の設定から、聞かれたときに作る。psql・ORM・移行の道具は、これで表の形を知る。シャードには何も聞かない |
| `crates/host/fetch` | ほかのサーバーに HTTP(S) で聞く部品(`oleaph-fetch`)。S3 互換の置き場、Filecoin の事業者、アプリの outcall が使う |
| `crates/access/doors/postgres` | PostgreSQL 互換の入口(`oleaph-postgres`): プロトコル 3 の読み書き、値と型の変換(テキストと 2 進)、取引。TLS と、署名した期限つきの通行証(`Pass`)で、だれが何をしてよいかを確かめる。SQL は `oleaph-query` に渡す。1 文だけのときは取引を開かずに送る |
| `crates/access/doors/resp` | Redis 互換の入口: RESP2/RESP3 の読み書き、型付きのコマンド、1 つの名前空間のキーに `Direct` で実行する `Connection`、TCP の `serve` |
| `crates/replication/bft` | BFT 合意の試作: 2 段階確定の HotStuff(ビューごとにリーダー交代、タイムアウト証明)を、時計も I/O も持たない決定論的な状態機械 `Core` として実装。投票は、そのステップの記録(ブロック・安全性の状態・確定位置)を `Journal` が WAL に書いてからでないと送れず、再起動時は `Core::recover` で同じビューに二度投票しない。確定したブロックのコマンドは `Ledger` が `ShardState` に適用する。`Replica` がこれらをまとめて `Replicated` を実装する(送受信とタイマーは `Host` トレイトの裏)。コマンドは受けたレプリカから次に提案するリーダーへ転送し、決めることがないあいだリーダーは提案しない(空ブロックで回り続けない)。1000 ブロックごとに状態を 1 MiB のチャンクに分けたマニフェストのルートで名づけ、各レプリカが合意鍵で署名したものがクォーラム集まるとチェックポイントの証明になる(自分の状態だけ違うレプリカは止まる)。各レプリカはチェックポイントの状態を `<journal>/states/` に書き、証明されたらそれより前のジャーナルとブロックを捨て、再起動時はその状態から再生する。ブロックを捨てられて追いつけないレプリカは、証明済みチェックポイントの状態をほかのメンバーからマニフェスト、1 MiB のチャンクの順に取り寄せ(どれもハッシュで検査)、その続きから決める。悪意あるノード(沈黙・二重提案・二重投票・なりすまし)と、同期前の書き込みを失うクラッシュを含むシミュレーションで検査 |
| `crates/replication/keeper` | バケットをクラスタの外の置き場に写す写し係 `Keeper` と、置き場だけから戻す `Copies`(`oleaph-keeper`)。中身は 256 MiB までの束(CARv1)にまとめ、暗号化して送る。どのファイルも一度だけ、自分だけの名前で置くので、置き場にロックや条件付きの書き込みは要らない。手順の仕様は `specs/keeping` |
| `crates/replication/raft` | Raft ログストア・状態機械・スナップショット・`Replica`、シャードごとのレプリカを束ねる `Store` (`crates/replication/cft` の核の上) |
| `crates/replication/cft` | CFT 合意の自前の核: 時計も I/O も持たない決定論的な状態機械 `Core`。リーダーは追記をすぐ送り、自分のディスクへの同期と並べて走らせる(並列追記)。各レプリカはディスクが持つ分だけを確認し、過半数のディスクが持てばコミット。`specs/raft/raft.qnt` のモデルとトレースで突き合わせる。`Node` が核を動かす: 署名つき WAL の `Journal`、同時に届いた提案のまとめ送り、メッセージと同期完了を届けたスレッドがその場で核を進める(スレッド間の受け渡しを減らす)。通信路は `Link` トレイトの裏 |
| `crates/checks/history` | 実行履歴の検査器(Elle の list-append 方式): 記録したトランザクションの読みと追記から依存グラフを作り、直列化可能性を破る異常(G0・G1a・G1b・G1c・G-single・G2 など)を報告する |
| `crates/checks/sim` | 決定論的シミュレーション(シード付きネットワークと障害、参加・離脱、分割、レプリカ移動。シャード横断トランザクションは `oleaph-client` の調整役で動かす) |
| `crates/net` | QUIC トランスポート(quinn、Raw Public Key の相互認証。署名方式は鍵のアルゴリズムに従う。鍵交換は耐量子のハイブリッド X25519MLKEM768 のみ、暗号は aws-lc-rs)。feature `bft` で BFT レプリカも同じ接続で運ぶ(既定はオフなので Raft だけなら BFT に依存しない) |
| `crates/node` | `oleaph` バイナリ: ノード 1 つ(全シャードのレプリカ)をプロセスとして動かすコンソール |

プロトコルの仕様は `specs/` に [Quint](https://quint-lang.org/) で書き、`specs/check.sh` で
シミュレーションとモデル検査にかける(BFT 合意 `dag`、CFT 合意 `raft`・`curp`、
シャード横断トランザクション `txn` など。詳細は `specs/README.md`)。依存のない小さな純粋関数は `verus/check.sh` で
[Verus](https://github.com/verus-lang/verus) がすべての入力について証明する(詳細は `verus/README.md`)。

シミュレーションは既定で 12 シード。`OLEAPH_SIM_SEEDS=500 cargo test -p oleaph-sim --release`
で増やし、`OLEAPH_SIM_SHARD=k/n` でシードを n で割った余りが k のものだけに絞る(CI は4ジョブに分ける)。
失敗したシードは `OLEAPH_SIM_SEED=<seed>` で再現する。シードはコアの数だけ並べて回す(`oleaph_sim::each_seed`)。

## トランザクションの分離性

保証すること: コミットしたトランザクションは直列化可能(serializable)。1 シャードの
トランザクションはコミット版に、シャード横断のトランザクションはプライマリでのコミット点に
並ぶ。読むだけのトランザクションもログには書かないが、読んだレプリカの状態で、書くものと
同じ検査(読んだ版より後に読んだものへの書き込みがないか、準備中のトランザクションの
ロックがないか)を通ってからコミットになる。

保証しないこと:

- 実時間の順序(strict serializability / 線形化可能性)。あるトランザクションのコミットが
  返った後に始めたトランザクションが、それより前の版を読むことはありうる。
- アボートしたトランザクション、結果不明のトランザクションが読んだ値の一貫性。シャード
  横断のトランザクションはシャードごとに別の版を読むので、途中の読みは食い違うことがあり、
  その場合はコミットの時点でアボートになる。
- `cft` と `bft` をまたぐトランザクション(`mix` で許可したもの)の、BFT 側での保証。安全性は `cft` 側の運営者を信頼したものになる。なお、名前空間をまたぐトランザクションは下の検査の対象外。

検査: `crates/checks/sim/tests/isolation/main.rs` が、障害(クラッシュ・電源断・再起動・分断・要求の重複・
決定記録の回収・途中で止まる調整役)の下で 1 シャード・シャード横断・読むだけのトランザクションを混ぜて流し、
各トランザクションが何を読み何を追記したかを `oleaph-history` で検査する。検査器そのものは
異常をわざと作った履歴で反例を出すこと、直列実行の履歴(proptest)を通すことを確かめている。
見つからなかったことは、その範囲(シード数・3 ノード・2 シャード・キー 6 個)で異常が
出なかったという意味で、どの実行でも成り立つという証明ではない。実時間の順序、範囲読み
(述語)の異常は検査していない。

これとは別に、[`outside/`](outside/README.md) が本物の `oleaph` を CFT は 3 台、BFT は 4 台動かし、
強制終了・一時停止・通信の切断・電源断・シャードの分割で外から壊しながら、クライアントが
受け取った答えを他の作者の検査器(Porcupine と、Elle の Go 版)で確かめる。BFT では 1 台に、
同じ鍵で 2 つ動かす、署名したことを忘れて起きる、という嘘もつかせる。

## 使ってみる

TypeScript と Python からキーと値・グラフ・日時を扱う例が [`examples/`](examples/README.md) にある。
1 ノードのクラスタを立てるスクリプトも付いている。

## ローカルで 3 ノードを動かす

各ノードはディレクトリに秘密 `node.secret` を持ち、そこから WAL 署名鍵と通信鍵を
用途別に導出する。`oleaph key` は秘密を作り(既にあれば読み)、通信鍵の公開鍵を表示する。

```sh
cargo build -p oleaph-node
K=target/debug/oleaph
K1=$($K key n1); K2=$($K key n2); K3=$($K key n3)
P1=1=127.0.0.1:7001,$K1; P2=2=127.0.0.1:7002,$K2; P3=3=127.0.0.1:7003,$K3

# 端末をノードごとに分けて起動する。--found を付けた 1 台がクラスタを作る。
$K run --id 1 --dir n1 --listen 127.0.0.1:7001 --peer $P2 --peer $P3 --found
$K run --id 2 --dir n2 --listen 127.0.0.1:7002 --peer $P1 --peer $P3
$K run --id 3 --dir n3 --listen 127.0.0.1:7003 --peer $P1 --peer $P2
```

起動したノードは標準入力からコマンドを読む。書き込みと読み出しはキーを持つシャードの
リーダーで行う(`status` でシャードごとのリーダーが分かる)。メンバー変更はノードが持つ
全シャード(メタシャード `s0` を含む)に適用される。

```text
put <key> <value> | del <key> | get <key> | split <key>    (どれも末尾に in <名前空間> を付けられる)
shards | namespace <名前> cft | namespaces
status | members | add <id> <addr> <key> | promote <id> | remove <id> | collect | quit
```

`split m` は `m` を含むシャードを `m` で分け、`m` 以降を新シャードにする。新シャードの
ID はメタシャードが割り当て、分割後の両半分を登録簿に報告する。`shards` はこのノードが
率いるシャードの配置を報告してから、登録簿にある全シャードの範囲・エポック・レプリカを
表示する。どちらもメタシャードのレプリカを持つノードならどこからでも実行でき、呼び出しは
メタシャードのリーダーに届く。

### 名前空間

名前空間はキー空間の独立した区画で、合意方式(assurance)は作るときに決まる。シャードは
必ずどれか 1 つの名前空間に属し、分割もその中でしか起きない。同じキー `user/1` でも
名前空間が違えば別のデータになる。名前空間を指定しないキーは、クラスタ創設時からある
`default`(`ns0`)のキーになるので、名前空間を使わなければ今までどおり動く。

方式の名前は、耐える故障の種類で呼ぶ(アルゴリズム名とは分ける)。

- `cft`(Crash Fault Tolerant、中身は Raft): 速度重視。レプリカは全部 1 人の運営者が
  持ち、過半数が生きていれば止まらないが、レプリカの不正には耐えない。
- `bft`(Byzantine Fault Tolerant、中身は HotStuff-2): BFT 耐性・分散化重視。
  レプリカは運営者ごとに 1 つで、3 分の 1 未満の不正に耐える。コンソールからではなく
  委員会ファイルの `namespace` 行で作る(下の「BFT シャードを動かす」を参照)。

```text
namespace payments cft       # 名前空間 payments を作り、最初のシャードをメタシャードの投票者で立てる
put melon red in payments
get melon in payments        # red
get melon                    # default の melon(別のデータ)
namespaces                   # default ns0 cft / payments ns1 cft
```

名前は英小文字・数字・`-` の 1〜63 文字(英字で始まり `-` で終わらない)。メタシャードが
名前空間の ID と最初のシャードの ID を 1 つのトランザクションで取り、そのシャードを
投票者の上に登録してから、コマンドを打ったノードが自分のレプリカを種から始める。その
ノードが選挙を始め、他の投票者はリーダーからシャードを受け取る。

ファイルの塊を分けて置く保管役になるノードは、起動時に `--room <GiB>`(預かれる大きさ)と、
あれば `--place <地域>/<データセンター>` を渡す。リーダーが保管役の台数から符号を選び、同じ塊の
片が 1 つの地域やデータセンターに偏らないように席を割り当てる。コンソールの `rooms` が今の割り当てを
並べ、`dismiss <id>` が外す。

| 保管役 | 置き方 | ディスクに置く量 | 失ってよい台数 |
| --- | --- | --- | --- |
| 2 台まで | シャードのレプリカが丸ごと持つ | レプリカの数だけ | レプリカの少数派 |
| 3〜5 台 | 丸ごと 3 つ | 3 倍 | 2 |
| 6〜8 台 | 4 片+予備 2 片 | 1.5 倍 | 2 |
| 9〜13 台 | 6 片+予備 3 片 | 1.5 倍 | 3 |
| 14 台から | 10 片+予備 4 片 | 1.4 倍 | 4 |

この表は `cft` の名前空間の塊のもの。書き込みは、
塊を戻せる数に、シャードのレプリカの少数派の分を足した片がディスクに入ったところで返る。残りの片は
裏で届く。0.5 秒待っても足りなければ、レプリカにも丸ごと預けて返し、片は後で作る。保管役が増減して
置き方が変わると、各ノードは新しい席の片を取り寄せ、全員が持つと答えてから古いものを消す。目録は塊の
名前だけを持つので、書き換えない。`--archive` への写しは、塊ごとに保管役のうちの 1 台が元に戻して送るので、
`--archive` は保管役になるノードの全部に付ける。

`bft` の名前空間の塊は、そのシャードの委員会が片で持つ。保管役は使わず、設定も要らない。書き込みは、
定足数のメンバーが塊を丸ごと受け取り、名前(ハッシュ)と合うことを確かめて返る。そのあと各メンバーが
自分の片を切り出し、全員が片を持つと答えてから丸ごとを消す(ノードが 1 時間に 1 度見回るときと、委員会が
変わったとき)。嘘をつくメンバーがいても、もう 1 台のディスクを失うところまで読める。片は自分で切ったもの
だけを信じるので、他のノードから片を渡されても受け取らない。止まったメンバーがいる間は丸ごとを消さない。

| 委員会 | 置き方 | ディスクに置く量 |
| --- | --- | --- |
| 3 台まで | 全員が丸ごと持つ | 台数だけ |
| 4 台 | 2 片+予備 2 片 | 2 倍 |
| 7 台 | 4 片+予備 3 片 | 1.75 倍 |
| 10 台 | 6 片+予備 4 片 | 1.67 倍 |
| 13 台 | 8 片+予備 5 片 | 1.63 倍 |

片を持つノードどうしは、互いに本当に持っているかを抜き打ちで確かめる。どのノードも 1 時間に 1 度、自分も
片を持つ塊から 16 個を乱数で選び、同じ塊のほかの席に、片の中の 1 KiB を 1 か所ずつ見せてもらう。見せる
ものには片のハッシュまでの道筋(最大 10 個のハッシュ)が付くので、尋ねた側は片を持たなくても
確かめられる。尋ねられた側は片を全部読むので、壊れたものも見つかって作り直される。1 日以上おいて
2 度見せられなかった片は落第として、`--metrics` の `oleaph_audits_failing{node="<id>"}` に数が出る
(見せられれば消える)。0 より大きいままのノードは、ディスクを確かめるか、`dismiss` か委員会の
入れ替えで外す。自動では外さない。答えないだけのノードは数えない(1 時間黙った保管役の席は、リーダーが
ほかへ移す)。どのノードが何度どう答えたかは `oleaph_audits_total` で分かる。

保管役 6 台なら 1 台が 1 日に約 1,900 か所を尋ねられるので、片の 1% を失ったノードはまず見つかり、
0.1% でも 1 日で 85% ほどの確率で疑いがかかる。ただし、`bft` で片を捨てて嘘をつくメンバーが、尋ねられる
たびにほかのメンバーから片を集めて答えることまでは防げない。

1 つのトランザクションで複数の名前空間をまたげる。方式が同じ名前空間どうしは自由にまたげる。
`cft` と `bft` をまたぐには、運営者がその組に許可を与える必要がある(コンソールの
`mix <名前> <名前>`、メタシャードに記録される)。またいだトランザクションは `bft` 側で
確定する(プライマリを `bft` 側に置く)が、安全性は弱い `cft` 側と同じで、`cft` 側の運営者を
信頼することになる。`namespaces` は許可の組も `mix ns0+ns7` の形で並べる。

4 台目を足すには、既存ノードを `--peer` に並べて `--found` なしで起動し、リーダーで
`add 4 127.0.0.1:7004 <4 の公開鍵>` を実行する。スナップショットとログで追いついた後に
`promote 4` が通る(追いつく前は `cannot vote yet` で断られる)。`remove <id>` で抜く。
再起動は同じコマンドを `--found` なしで実行すればよい。

クライアントもノードと同じく鍵で認証する。ノードには信頼するクライアントの公開鍵を
`--client <key>` で渡す(複数可)。クライアントが使えるのはクライアント用の経路だけで、
Raft やメタシャードの呼び出しは断られる。`--client` で渡した相手は、ノードにあるデータを
すべて読める。鍵を知らない相手も受け入れるには `--guests <n>` を付ける(「多くの名前空間で
1 つのシャードを分け合う」を参照)。

```sh
C=$($K key client)   # クライアントの鍵。各ノードを --client $C 付きで起動する
$K client --dir client --peer $P1 put apple red put melon green
$K client --dir client --peer $P1 get apple get melon
```

`oleaph client` は並べた操作(`get <key>`・`put <key> <value>`・`del <key>`)を
1 つのトランザクションとして実行する。キーは操作の後ろの `in <名前>` の名前空間、なければ
`--namespace <名前>` の名前空間のもの(どちらもなければ `default`)。シャードをまたぐときは
二相コミットになる。
`--peer` のノードからシャード地図を受け取り、各シャードのリーダーへ直接送る。
`committed at <版>` なら書き込みは確定、`aborted` は競合なので再実行すればよい。

シャード横断トランザクションの決定は、期限から 10 分経つとメタシャードのリーダーが
1 分ごとに回収して忘れる。コンソールの `collect` で今すぐ回収もできる。

### 常駐プログラムを動かす

Oleaph Daemons のコマンド `oleaph daemon` は、書き換えていない Discord bot・Slack アプリ・
Telegram bot・Twitch bot を動かし(Node.js・Bun・Python)、その状態を CFT の名前空間に置く。
動かしてよい機械のそれぞれで同じ名前(ここでは `support-bot`)を付けて起動しておくと、
1 つだけが bot を動かし、ほかは待つ。動かしている機械が落ちると、数秒でほかの機械が
続きから動かす。発言の処理は、途中で落ちても最後まで行われる。Discord では返信は二重にならない。

```sh
$K daemon support-bot --dir client --peer $P1 --discord-token token.txt -- node bot.js
$K daemon support-app --dir client --peer $P1 --slack-tokens tokens.txt -- bun app.ts
$K daemon telegram-bot --dir client --peer $P1 --telegram-token token.txt -- python3 bot.py
$K daemon twitch-bot --dir client --peer $P1 --twitch-credentials credentials.txt -- node bot.js
```

Bun は 1.5 以上に限る。`bun build --compile` で作った実行ファイルと、`Bun.fetch`・`Bun.connect` を直接呼ぶ
プログラムは動かせない(ふつうの `fetch` は使える)。

Slack アプリは Socket Mode を使うものに限る。`tokens.txt` には、1 行目に `xapp-`、2 行目に `xoxb-` で
始まるトークンを書く。Telegram bot は `getUpdates` で更新を取りに行くもの(ライブラリの既定の動かし方)に
限る。プログラムには仮のトークンを渡す。番号の部分は本物と同じにして、`123456:placeholder` のように書く。
Slack と Telegram には二重の投稿を見分ける公開された方法がないので、返信を送っている最中に落ちると、
その返信だけは 2 回届くことがある。

Twitch bot は EventSub を WebSocket で受け取るもの(Twurple や TwitchIO)に限る。`credentials.txt` には、
アプリのクライアント ID、クライアントシークレット、bot の利用者のリフレッシュトークンを 1 行に 1 つずつ書く。Twitch はイベントを
一度しか送らないので、待っている機械も接続して聞き、動かしている機械が聞き逃したものを渡す。取りこぼさない
ためには 2 台か 3 台で起動しておく(Twitch の接続は 1 人の利用者につき 3 本まで)。

`--dir` の鍵はノードに `--client` で許可しておく。トークンはプログラムには渡らない。
`--redis 127.0.0.1:0` を付けると、プログラムのデータも名前空間に置く。プログラムは環境変数
`REDIS_URL` の Redis につなぐだけでよい。1 件の発言の処理中に書いたものは、処理が終わるときに
まとめて 1 回だけ保存するので、途中で落ちてやり直しても、集計などが二重に増えることはない。
データは `oleaph redis` から `{support-bot}:kv:<キー>` という名前で読める。
`SIGTERM` か Ctrl-C で止めると、送信中の返事を記録してからすぐ次の機械に渡す。仕組みと制約は
[Lenticel](https://github.com/wiyota/lenticel) を参照。

### Redis クライアントから使う

`oleaph redis` はクライアントとしてクラスタに参加し、1 つの名前空間のキーを Redis の
プロトコル(RESP2/RESP3)で配る。`redis-cli` や各言語の Redis クライアントがそのまま繋がる。

```sh
$K redis --dir client --peer $P1 --namespace default --listen 127.0.0.1:6379 &
redis-cli set apple red
redis-cli get apple
```

使えるのは文字列のコマンド(`GET`・`SET [NX|XX] [GET] [EX|PX|EXAT|PXAT|KEEPTTL]`・`SETNX`・
`SETEX`・`PSETEX`・`GETSET`・`GETDEL`・`GETEX`・`DEL`・`UNLINK`・`EXISTS`・`MGET`・`MSET`・
`INCR`・`INCRBY`・`DECR`・`DECRBY`・`APPEND`・`STRLEN`・`TYPE`・`SCAN`・`KEYS`)、期限
(`EXPIRE`・`PEXPIRE`・`EXPIREAT`・`PEXPIREAT`・`TTL`・`PTTL`・`EXPIRETIME`・`PEXPIRETIME`・
`PERSIST`)、Hash(`HSET`・`HMSET`・`HSETNX`・`HGET`・`HMGET`・`HEXISTS`・`HSTRLEN`・`HLEN`・
`HDEL`・`HINCRBY`・`HGETALL`・`HKEYS`・`HVALS`)、Sorted Set(`ZADD [NX|XX] [GT|LT] [CH] [INCR]`・
`ZINCRBY`・`ZREM`・`ZSCORE`・`ZMSCORE`・`ZCARD`・`ZCOUNT`・`ZRANK`・`ZREVRANK`・
`ZRANGE [BYSCORE] [REV] [LIMIT] [WITHSCORES]`・`ZREVRANGE`・`ZRANGEBYSCORE`・
`ZREVRANGEBYSCORE`)、トランザクション(`MULTI`・`EXEC`・`DISCARD`・
`WATCH`・`UNWATCH`)と接続まわり
(`PING`・`ECHO`・`HELLO`・`SELECT 0`・`CLIENT`・`COMMAND`・`INFO`・`CLUSTER`・`QUIT`・`RESET`)。
1 シャードで済む書き込みはそのシャードのログに 1 コマンドで入り、`MSET` はキーが複数の
シャードにまたがると二相コミットで全部か無しかになる。`INCR` など読んでから書くコマンドは、
シャードが適用するときに読んで書く 1 つのスクリプトになる。
Oleaph DB 独自の拡張として、`INCR`・`DECR`・`INCRBY`・`DECRBY` の後に `MIN n`・`MAX n` を
付けると、和がその範囲を外れるときは何も書かず nil を返す(`DECRBY stamina 10 MIN 0` は足りる
ときだけ減らす。1 往復で `WATCH` も Lua も要らない)。`MULTI` の中で範囲を外れると `EXEC` 全体が
何も書かずエラーになる。複数キーの `DEL` はキーごとに消す。
`MULTI` から `EXEC` までのコマンドは 1 つのスクリプトとして 1 シャードで続けて走る。
`WATCH` したキーが `EXEC` までに書かれていれば何も書かず nil を返す(シャードが保つ版より
古い監視も nil)。Redis と違う点: キーが複数のシャードにまたがる `EXEC` と `WATCH` は
`CROSSSLOT` で断る。途中のコマンドが失敗する(数でない値への `INCR` など)と、他も含めて
何も書かず `EXEC` がエラーになる。`MULTI` の中に入れられるのはキーを触るコマンドだけで、
それ以外は `EXEC` で全体を捨てる。BFT の名前空間への書き込みはゲートウェイの caller 鍵で署名する。
BFT の名前空間の `GET` は、委員 1 人が渡す証明を確かめて答える。委員会が 20 秒以内に証言した状態で、
そのゲートウェイから書いたものは必ず含み、一度見せた状態より前には戻らないが、ほかから
書かれた直後の値はまだ見えないことがある。
最新の値が要るときは、ログを通る `SET … GET` か、書き込みも含む `MULTI` で読む。
Redis のキーは名前空間のキーそのものではなく、印 `0xFF`・スロット(2 バイト)・名前・終わり・
部分(文字列は `s`)と並べた別のキーに入る。スロットは Redis Cluster と同じ(名前の CRC16 を 16384 で
割った余り、`{tag}` があればその中身から)。シャードはスロットの切れ目でだけ分かれるので、1 つの
Redis キーの部分と、同じスロットのキーは必ず同じシャードに載る。`SCAN`・`KEYS` はスロットの順に返す。ゲートウェイの外から書いたキーは `SCAN`・`KEYS` に出ない。
Hash は見出し(フィールド数と期限)とフィールドごとのキーで持ち、書き込みはシャードが適用時に
走らせるスクリプトで数を合わせる。`HINCRBY` も `MIN`・`MAX` を取る。`HGETALL` は名前の範囲を
1 版で 1 回読む。Hash に文字列のコマンドで書く(`INCR` など)と、文字列に Hash のコマンドを使うと
`WRONGTYPE`。Redis と違う点: Hash に `GET` すると nil、`SET NX` は `WRONGTYPE`、`HGETALL` などは
`MULTI` の中に入れられない。
Sorted Set も見出し(メンバー数と期限)の下に、メンバーごとに名前順のキー(スコア)と
スコア順のキー(スコアと名前を並べた空の値)の 2 つを持つ。スコアは並べると数の順になる
8 バイトで書く。CFT シャードのリーダーは木の枝に生きたキーの数を持つので、`ZRANK`・`ZRANGE` の
位置・`ZCOUNT` はメンバー数によらず木を数段たどるだけで 1 往復で答える。BFT の名前空間では集合を
1 版で丸ごと読んで数える。Redis と違う点: `BYLEX` は使えない、`ZRANGE` などは `MULTI` の中に
入れられない、スコアは RESP3 でも文字列で返す、1 回の `ZRANGE` が返すのは 65536 件まで。

ノードは `--redis <addr>` で自分の中から既定の名前空間を配る(自分が率いないシャードの分は
QUIC で転送する)。`--redis-cluster <addr>` なら Redis Cluster の 1 ノードとして配る: Redis を
配るノードはそれぞれのアドレスをメタシャードに記録し、各シャードのスロットをそのリーダーの
ノードのものとして `CLUSTER SLOTS`・`CLUSTER SHARDS`・`CLUSTER NODES`・`CLUSTER INFO`・
`CLUSTER MYID`・`CLUSTER KEYSLOT` に答える。他のノードが率いるスロットのキーには
`MOVED <slot> <addr>` を返すので、`redis-cli -c` や `redis-benchmark --cluster` などの Cluster 対応
クライアントはリーダーに直接繋ぐ。1 つのコマンドや `MULTI` のキーが複数のスロットにまたがると
`CROSSSLOT`。`READONLY`・`READWRITE`・`ASKING` は何も変えず `OK`。リーダーが Redis を配らない
シャードのスロットは受けたノードが自分の分として転送する。console の `split slot <n>` は
スロット `n` の始まりで既定の名前空間のシャードを割る。

### アプリを HTTP で呼ぶ

名前空間は Wasm の手続きの束(アプリ)を入れられる。CFT の名前空間では運営者が console で
入れ、各シャードのリーダーが 5 秒ごとにメタシャードの記録と比べて入れ替える。本体は 1 MiB ごとに
分けてメタシャードに記録し、各シャードのログにはダイジェストだけを載せる。本体の大きさは既定で
64 MiB まで、`sizes` で 100 MiB まで上げられる。

```text
install default shop shop.wasm    # 入れる・版を差し替える
uninstall default shop            # 外す
writers default apps              # アプリの呼び出しだけが書ける(anyone で戻す)
fuel default 1000000              # 書くかもしれない 1 回の呼び出しが燃やせる燃料(既定 10 億、最大 100 億)
read-fuel default 5000000000      # 読むだけの 1 回の呼び出しが燃やせる燃料(既定 50 億、最大 100 億)
memory default 256MiB             # 1 回の呼び出しが持てるメモリ(既定 128 MiB、最大 512 MiB)
http default 2MiB 4MiB            # HTTP の要求と返信の本文の大きさ(この値が既定、それぞれ最大 32 MiB)
outcalls default api.example.com:443 10.0.0.7:8080   # アプリが外へ呼べる宛先(none で閉じる)
apps                              # 名前空間ごとのアプリと版、書ける者、書きと読みの燃料、メモリ、HTTP の大きさ、宛先
```

BFT の名前空間のアプリは、charter の `controller <principal>` が名指す管理者が `oleaph apps` で
入れる。本体は 1 MiB ごとに分けて管理者の鍵で署名して送り、委員会の各メンバーが先に
コンパイルを済ませてから、全員が同じ高さで切り替わる。それまでは前の版が動く。書くかもしれない呼び出しは合意を通り、全員が同じ高さで実行する。読むだけの呼び出し
(HTTP の GET など)はブロックに載らず、委員会の f+1 台が同じ版で同じ答えを返したときに答える。1 つの高さで
燃やせる燃料は 10 億で、超えた分の呼び出しは次の高さへ回す。読むだけの呼び出しはこれに数えず、
状態の写しの上で別のスレッドが走らせる。長い読みの間も合意と書き込みは進むので、燃料は `read-fuel` で
書きとは別に決める(既定 50 億、最大 100 億)。複数シャードにまたがる読みと、キーがページにある CFT の
シャードの読みは、書きと同じ燃料までになる。アプリに見える呼び出し元は、
命令に署名した本人か、ノード経由の HTTP なら要求に署名した本人で、署名がなければ「誰でもない」に
なる。署名つきの要求はそのまま命令に載り、委員会の全員が署名を確かめて要求から呼び出しを
作り直すので、間に立つノードは呼び出し元も中身も変えられない。このとき HTTP ハンドラに見えるヘッダーは、
ホストと、`oleaph-headers` に名前を挙げて署名に含めたものだけになる。WebSocket でも、
サブプロトコル `oleaph.signed` でつなぎ、メッセージを 1 通ごとに署名すれば、アプリに本人が見える
(CFT の名前空間でも同じ。形式は `oleaph-http` の説明)。Web ページからは `@oleaph/signer`
(`crates/access/http/js`)が、要求にもメッセージにも利用者の署名をつける。接続の名前は本人の principal で始まり、
その接続のメッセージは本人の署名がなければ委員会が断る。間に立つノードにできるのは、メッセージを
期限(最大 5 分)まで遅らせるか、捨てるか、順番を入れ替えることだけで、順番の入れ替わりと抜けは
`connection-message` ヘッダーの番号で分かる。切断の知らせ(`DISCONNECT`)には署名がなく、接続の名前を
知る者なら誰でも送れるので、アプリは手がかりとしてだけ扱う。タイマーと
同じシャードのアプリへのメッセージは、委員会の全員が各高さの初めと終わりに、その高さの時刻で動かす
(燃料は高さの上限の半分まで)。アプリが配信(publish)したメッセージは、メンバーのノードなら
自分の適用したとおりに、それ以外のノードなら f+1 台が同じ内容を同じ順番で伝えたときに
WebSocket へ流す。WebSocket の応答に書く GRIP の `publish`(JS の `socket.publish`)は、同じ
ノードにつないだ相手にだけ届く。複数シャードにまたがる呼び出しは、最初のキーを持つシャードの
メンバーが試しに走らせて読むキーを決め、関わる全シャードの委員会が、読んだ値の同じ一覧の上で
それぞれ走らせ直す。各委員会は一覧のうち自分のキーの値を確かめ、自分の分の書き込みだけを準備するので、
間に立つノードを信用しない。読めるのは合わせて 2 MiB までで、外への要求と配信はできない。
他のシャードのアプリへのメッセージは、委員会のメンバーが交代で運ぶ。送ったシャードの委員会が
「このメッセージを送った」と証明し、受けたシャードは自分で確かめてから 1 回だけ走らせ、返事に
自分の証明をつけて返すので、運んだノードを信用しない。

```sh
oleaph apps --dir me --charter ledger.charter --namespace ledger install shop shop.wasm
```

ノードは `--http <addr>` で、アプリの手続きを HTTP で呼べるようにする。パスが名前空間・アプリ・
手続き、クエリの `key` が呼び出しの触れるキー接頭辞、`arg` が引数で(どちらも繰り返せ、
パーセント符号を外したバイト列)、空でない本文は最後の引数になる。`GET` は読むだけの
呼び出し(リーダーが合意なしに答える)、`POST`・`PUT`・`PATCH`・`DELETE` は書く呼び出し
(全レプリカが適用時に実行)。手続きの返事が本文で、うまく終われば 200、失敗すれば 422
(何も書かない)。

```sh
curl 'http://127.0.0.1:8080/default/shop/stock?key=item%2F&arg=sword'
curl -X POST 'http://127.0.0.1:8080/default/shop/buy?key=player%2F1' --data 'sword'
```

接頭辞が複数のシャードにまたがる呼び出しは、それらのシャードをまたぐトランザクションとして動く。
1 つのシャードに収まる呼び出しより合意の回数が多く、返事は遅くなる。またぐ呼び出しから外部への
HTTP(outcall)と publish はまだできない。

### 文章を HTTP で検索する

ノードは `--http <addr> --http-search <名前空間>` で、その名前空間の検索(`GET /<名前空間>/_search?q=…`)と
質問(`POST /<名前空間>/_ask`)に HTTP で答える。`--http-search` は名前空間ごとに 1 回ずつ書く。
検索はどの文章も見せうるし、だれが聞いたかは確かめないので、書かなければ 403 で断る。
グラフの頂点と辺のプロパティは検索の対象にならない。

### 検索だけを単独で使う

`oleaph search` は、1 台で動く検索エンジンを起動する。設定は要らず、文書は JSON のまま入れる。

```sh
cargo run --release -p oleaph-node -- search --dir /tmp/search
# searching at http://127.0.0.1:7700

# 文書を入れる。索引がなければ作る。答えが返った時には、もう探せる。
curl http://127.0.0.1:7700/indexes/goods/documents \
  --data '[{"id": 1, "name": "麻のシャツ", "price": 9800}, {"id": 2, "name": "red cap", "price": 3200}]'
# {"stored":2}

curl http://127.0.0.1:7700/indexes/goods/search --data '{"q": "シャツ"}'
# {"hits":[{"id":"1","score":1.0,"text":"麻のシャツ","document":{"id": 1, "name": "麻のシャツ", "price": 9800}}]}
```

文書には `id`(512 バイトまでの文字列か整数)が要る。同じ `id` の文書は、後から入れたものに置き換わる。
文書は配列でも、1 行に 1 つずつ並べても(NDJSON)よく、1 回の要求は 32 MiB まで。

| 要求 | すること |
| --- | --- |
| `GET /indexes` | 索引の一覧 |
| `DELETE /indexes/<索引>` | 索引を文書ごと消す |
| `POST /indexes/<索引>/documents` | 文書を入れる |
| `GET /indexes/<索引>/documents/<id>` | 文書を 1 つ読む |
| `DELETE /indexes/<索引>/documents/<id>` | 文書を 1 つ消す |
| `POST /indexes/<索引>/documents/delete` | `{"ids": [1, 2]}` の文書を消す |
| `POST /indexes/<索引>/search` | `{"q": "…", "limit": 20}` で探す。`limit` は 100 まで |
| `GET /health` | 動いているか |

文書を入れた答えが 200 なら、もう探せる。202 なら、文書は残ったが索引に入るのはこれから。
失敗は [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457) の形で返る。

意味でも探すには `--embedder <ダイジェスト>=<モデル>`、見つけたものをモデルに読ませて並べ直すには
`--reranker <ダイジェスト>=<モデル>` を付ける。どちらもなければ、語だけで探す。

だれが聞いたかはまだ確かめないので、この機械からの要求にだけ答える。`--listen` にほかの機械から届く
アドレスを書くと起動しない。中身は 1 台だけの Oleaph DB で、索引 1 つが CFT の名前空間 1 つになる。

### グラフに GQL と SQL で問い合わせる

ノードは `--http <addr> --http-gql <名前空間>` で、その名前空間のグラフへの問い合わせに HTTP で答える。
`--http-gql` は名前空間ごとに 1 回ずつ書く。だれでも聞けて、`GRANT` を一度もしていなければ
グラフの全部を読めるので、書かなければ 403 で断る。グラフを変える問い合わせ(`INSERT`・`SET`・`DELETE`
など)は、開いていても 400 で断る。値は `parameters` に分けて渡し、問い合わせの中では `$` を付けて呼ぶ。

```sh
curl -X POST 'http://127.0.0.1:8080/default/_gql' \
  --data '{"query": "MATCH (a:Person)-[:KNOWS]->(b) WHERE a.age > $age RETURN b.name", "parameters": {"age": 30}}'
# {"columns":["b.name"],"rows":[["Ada"]]}
```

同じグラフに SQL でも問い合わせられる。SQL からは、ラベルの 1 つ 1 つが表に見える。
頂点のラベルの列はプロパティで、辺のラベルにはさらに `id`・`src`・`dst` がある
(`id` という名前の列を宣言した表での読み方は、下の「表を宣言する」)。
表の名前の大文字と小文字は区別しない。値は配列で渡し、`$1` から順に呼ぶ。

```sh
curl -X POST 'http://127.0.0.1:8080/default/_sql' \
  --data '{"query": "SELECT name FROM person WHERE age > $1 ORDER BY name", "parameters": [30]}'
```

正しくない問い合わせとまだ支えていない構文は 400、見つけた値で計算できなかったときは 422 になる。

#### 見せるものを人ごとに決める

書き込める人が `GRANT` で、だれに何が見えるかを決める。見えないものは、無いものとして答える。
件数にも経路にも出ず、「見る権限がない」というエラーにもならない。答えが全体と違っても、聞いた人には分からない。

```text
GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Person TO PUBLIC
GRANT READ ON GRAPH CURRENT_GRAPH NODES Person {name} TO PUBLIC
GRANT TRAVERSE ON GRAPH CURRENT_GRAPH EDGES * TO PRINCIPAL '<principal>'
REVOKE READ ON GRAPH CURRENT_GRAPH NODES Person {name} FROM PUBLIC
```

- `MATCH`(辺には `TRAVERSE` とも書ける)は、頂点や辺があることを見せる。`READ` はプロパティを
  見せるが、`MATCH` のないものには効かない。
- 頂点は、見えるラベルを 1 つでも持てば見え、見えるラベルだけを示す。辺は、そのラベルと両端の頂点が
  どれも見えるときに見える。
- 相手は `PUBLIC`(だれでも)か、HTTP の要求に署名した principal。PostgreSQL の入口では、通行証に
  署名した principal。許したことは足し算で、取り消せるのは
  与えたとおりの許しだけ。与えていないものを取り消そうとすると、エラーになる。
- 最初の `GRANT` から、その名前空間では許したものだけが見える。全部を取り消しても、全部が見える状態には
  戻らず、だれにも何も見えなくなる。
- 取り消しに返事が返った後に始まった問い合わせは、必ず取り消した後の許しで答える(`specs/grants`)。
- App は、呼んだ人に見えるものだけを読む問いを選べる(Rust は `query.for_caller().gql(…)`、JavaScript は
  `db.forCaller.gql(…)`)。ふつうの `gql` は、名前空間が App に許したグラフの全部を読む。
- 書き込める人(ドライバのクライアントと、PostgreSQL の入口の `--postgres-writer`)には効かない。`_search` と `_ask` は、だれにも
  グラフの中身を見せない。応答の時間から、隠したものがあると推し量られることもある。

書けるクライアント(ドライバと `oleaph-query`)と、ノードの console の
`gql <名前空間> <文>` からは、索引を作り、消せる。App の問い合わせが使う索引は、App を入れるときに
ここで作る。

```text
CREATE INDEX ages FOR (n:Person) ON (n.age)
CREATE INDEX since FOR ()-[e:KNOWS]->() ON (e.since)
CREATE INDEX latest FOR (n)-[e:WROTE]->() ON (n, e.at)
CREATE CONSTRAINT names FOR (n:Person) REQUIRE n.name IS UNIQUE
DROP INDEX ages
DROP CONSTRAINT names
```

- 作り終わるまで文は返らない。その間も、ほかの問い合わせはグラフを読み書きできる。途中で止まったら、
  同じ文をもう一度送ると続きから進む。
- `CREATE CONSTRAINT` の後は、同じ値を持つ 2 つ目の頂点を作る文が失敗する。すでに同じ値が 2 つあれば、
  何も作らずに失敗する。
- 索引に入れられるのは、GQL が番号を付けたラベルだけ。順序の決まらない値(NaN など)を、索引のある
  プロパティに書く文は失敗する。
- 問い合わせは、`n.age = 30` や `n.age >= $low AND n.age < $high` のような条件を索引で探す。
  索引は手がかりで、見つけた頂点は必ず確かめ直す。作っている途中の索引と、過去の時点で
  まだ使えなかった索引は読まない。
- 辺の索引は、`e.since = 2020` のような条件の辺を、両端の頂点と一緒に見つける。矢印の向きは
  どちらでもよい。頂点の条件の方が狭く絞れるときは、頂点から辿る。
- `ON (n, e.at)` は、頂点ごとに、その頂点の辺を値の順に並べる索引で、頂点と同じシャードに置く。
  1 つの頂点から辿るときの辺の条件と、`ORDER BY e.at DESC LIMIT 10` のような並べ替えに使う。
  後者は、辺が何本あっても、答えに入りうる分だけを読む。入ってくる辺の順がほしいときは
  `(n)<-[e:WROTE]-()` と書く。

#### 表を宣言する

書けるクライアントからは、ラベルが何を持つかを SQL で宣言できる。宣言した表は、GQL で書いても守られる。

```sql
CREATE TABLE person (id INTEGER PRIMARY KEY, name TEXT NOT NULL, age SMALLINT DEFAULT 18);
CREATE EDGE TABLE knows (FROM person TO person, since DATE) ON DELETE CASCADE;
ALTER TABLE person ADD COLUMN mail TEXT;
ALTER TABLE person DROP COLUMN mail;
DROP TABLE knows;
```

- 書いた値は列の型に合わせる。合わない値、`NOT NULL` の列に値のない行、決めた端の間にない辺を
  書く文は失敗し、何も変わらない。確かめるのは文の終わりなので、文の途中では値がなくてもよい。
- 宣言のない列(プロパティ)は、これまで通り自由に書ける。断るには表の最後に `STRICT` と書く。
- `PRIMARY KEY` と `UNIQUE` は一意な索引(`person_pkey`、`person_name_key`)になる。
  `UNIQUE (book, nth)` のように複数の列の組でもよく、`CONSTRAINT 名前` で名前を付けられる。
  組のどれかが NULL の行は、何行あってもよい。
- 制約は `ALTER TABLE … ADD CONSTRAINT … UNIQUE (…)` と `DROP CONSTRAINT` で後から足し引きできる。
  `ADD PRIMARY KEY` の列は、前もって `NOT NULL` でなければならない。
- `team INTEGER REFERENCES team ON DELETE CASCADE` や
  `FOREIGN KEY (book, nth) REFERENCES line (book, nth)` と書くと、ほかの表の主キーか一意な列の組に
  ある値しか書けない。元の行を消したり変えたりしたときは、`ON DELETE`・`ON UPDATE` の
  `NO ACTION`(既定)・`RESTRICT`・`CASCADE`・`SET NULL`・`SET DEFAULT` に従う。
  確かめるのは文の終わりで、`DEFERRABLE INITIALLY DEFERRED` なら取引の終わり。
- 外部キーの列には、参照する行を探す索引が自動で付く。同じ列で始まる索引があれば、それを使う。
  前からある行も確かめ、相手のない行があれば宣言は取り消される。参照されている表と列は、
  `DROP … CASCADE` と書いたときだけ、参照を外して消える。
- `CREATE INDEX ON person (kind, at DESC)` は、先頭から等号で決まる列と、その次の列の範囲や
  並び順(`WHERE kind = 1 ORDER BY at DESC LIMIT 10`)を索引だけで引く。辺の表では、
  `src` か `dst` で始まる索引が、頂点ごとの辺の索引になる。`DROP INDEX` で消す。
- 前からある頂点と辺も宣言に合わせる。値の型を直し、既定値を埋める。合わせられないものが
  1 つでもあれば、宣言は取り消され、値は何も変わらない。その間も、ほかの問い合わせは読み書きできる。
- 辺の端になっている頂点は、辺が残っていると消せない。`ON DELETE CASCADE` なら辺も一緒に消える。
- `DROP TABLE` は、表が空のときだけ通る。`DROP COLUMN` は宣言だけを外し、書いた値は
  プロパティとして残る。
- `SERIAL` と `GENERATED … AS IDENTITY` の列は、値のない行に番号を付ける。番号は重ならないが、
  書く側がまとめて取るので、飛ぶことと、書いた順にならないことがある。`GENERATED ALWAYS` の列は
  番号を書けず、変えられない。前からある行に番号があれば、その最大の次から数える。
- 一意な値がもうある行を足すときのことは `ON CONFLICT` で決める。`DO NOTHING` はその行を捨て、
  `DO UPDATE SET` は前からある行を変える。同時に書いても、行が重なったり誤りになったりしない。
- `UUID` は 16 バイトで持つ。`DEFAULT gen_random_uuid()`(`uuidv4()` も同じ)と `uuidv7()` は、
  値のない行ごとに新しい UUID を作る。`uuidv7()` は作った順に並ぶので新しい行が索引の端に集まり、
  書き込みが多い表の主キーには `gen_random_uuid()` の方がシャードに散る。前からある行にも
  1 行ずつ作る。GQL では値を `CAST('…' AS UUID)` と書く。
- 辺の表の列は、`met_at TIMESTAMP STORAGE INLINE` のように書くと、辺そのものに置く。両端のどちらから
  辿っても、値をほかの場所から読まずに済み、置く場所も減る。置けるのは幅の決まった型(数、真偽、
  日付と時刻)で、1 つの表で合わせて 8 バイトまで。両端と値が同じ辺が何本あってもよいが、2 本目からは
  値を別に置く。`TIMESTAMP` は 1677〜2262 年の値を 8 バイトで置き、その外の値も別に置く。
- 頂点の表の列にも `STORAGE INLINE` と書ける。値は種類ごとに詰めて並べて置き、その列だけを読む集計が
  速くなる。
- `PRIMARY KEY (a, b)`・`UNIQUE (a, b)`・`CREATE INDEX … (a, b)` は、いくつかの列をまとめて見る。
  `ON CONFLICT (a, b)` は、同じ列のキー(書く順はどちらでもよい)で重なりを調べる。
- `REFERENCES` は、指す先の行がないまま確定することを断る。
- `CHECK (price > 0)` は、条件が偽になる行を断る。値がなくて分からない行は通す。条件には、その行の
  列と定数だけを書ける。`ALTER TABLE … ADD CHECK` は前からある行も確かめ、合わない行があれば
  取り消される。列の型を変えると、条件も新しい型で読み直す。その列を `DROP COLUMN` すると条件も消える。

```sql
INSERT INTO person (id, name) VALUES (1, 'Ann'), (2, 'Bob') ON CONFLICT DO NOTHING;
INSERT INTO person (id, name) VALUES (1, 'Anna')
  ON CONFLICT (id) DO UPDATE SET name = excluded.name WHERE person.age < 30 RETURNING *;
```

`WITH` の一番外側には `INSERT`・`UPDATE`・`DELETE` も書け、返した行を後の文で使える。どの文も、
始まる前のデータを読む。ほかの文が変えたことは、`RETURNING` の行からだけ分かる。返した行を
読まなくても、変更は 1 度ずつ全部される。どれかが失敗すれば、何も変わらない。

```sql
WITH gone AS (DELETE FROM task WHERE done RETURNING *)
INSERT INTO archive SELECT * FROM gone;
```

`ON CONFLICT` は GQL でも同じように書ける。値は `excluded` でなく、足すときに使った式で書く。

```gql
FOR p IN $people INSERT (n:person {id: p.id, name: p.name})
  ON CONFLICT (id) DO UPDATE SET n.name = p.name
```

どの表にも、データベースが付けた id がある。SQL では `_id`、GQL では `ELEMENT_ID` で読む。

| | `id` の列を宣言した表 | 宣言していない表 |
| --- | --- | --- |
| SQL の `id` | 宣言した列 | データベースの id |
| SQL の `_id` | データベースの id | データベースの id |
| GQL の `p.id` | 宣言した列(プロパティ) | そういうプロパティがあればその値 |
| GQL の `ELEMENT_ID(p)` | データベースの id | データベースの id |

- `_id` という名前の列は宣言できず、`_id` の値は変えられない。辺の表の `_src`・`_dst`(両端の
  データベースの id)と `src`・`dst` も同じ。
- 辺の表の `src`・`dst` は、端の表の主キーが `id` という列ならその値を、そうでなければデータベースの
  id を読む。だからどちらの表でも `person.id = knows.src` で結べる。
- 宣言のない頂点のラベルでは、SQL の `id` は GQL の `p.id` と同じプロパティを読む。

### PostgreSQL のクライアントで繋ぐ

ノードは `--postgres <addr>` で、`psql` や各言語の PostgreSQL のドライバに SQL で答える。
データベースの名前が名前空間の名前になり、書かなければ `default` に繋がる。

だれを入れるかは、必ず決める。

```sh
# 自分の principal。鍵がなければ作る
oleaph key ~/me --caller
# その人はすべてを読み書きし、ほかの人は notes だけを読む
oleaph run … --postgres 0.0.0.0:5432 \
  --postgres-writer <principal> --postgres-open notes \
  --postgres-cert cert.pem --postgres-key key.pem

export PGPASSWORD="$(oleaph pass ~/me notes --for 1h)"
psql 'host=db.example user=<principal> dbname=notes sslmode=verify-full sslrootcert=system'
psql 'host=db.example user=public dbname=notes sslmode=verify-full sslrootcert=system'
```

- パスワードの代わりに**通行証**を渡す。通行証は、principal の鍵が、1 つのデータベースと期限(既定は
  1 時間、長くて 7 日)に署名した文字。ノードは何も覚えずに確かめるので、パスワードの表はない。
  期限が切れても、繋いだままの接続は続く。鍵は耐量子のものだけを受け取る。
- 接続のユーザー名は、その principal。`public` で繋ぐと何も示さず、`PUBLIC` に許されたものだけを読む。
- `--postgres-writer` の人はすべての名前空間を読み書きし、`GRANT` で隠したものも見える。ほかの人は
  `--postgres-open` の名前空間を読むだけで、見えるのは `GRANT` で許されたもの(まだだれも `GRANT`
  していなければ全部)。隠した表と列は、`pg_catalog` にも出ない。
- 通行証は、暗号化した接続か、同じ機械からの接続でだけ受け取る。`sslmode=require` は相手を確かめずに
  通行証を渡すので、`verify-full` を使う。鍵の交換は、クライアントが X25519MLKEM768 を話せば耐量子になる。
- 証明書のファイルは 10 秒ごとに見る。更新しても、ノードを起こし直さなくてよい。
- 読むだけの人の取引は 1 つの時点を読む。その間に `GRANT` や `REVOKE` があると `40001` で失敗するので、
  最初からやり直す。その時点に見えなかったものが、後から見えることはない。
- 自分だけのネットワークでは `--postgres-anyone` で、だれでも、どの名前でも、すべてを読み書きできる。
- 1 文だけなら、HTTP やドライバと同じ往復の数で済む。`BEGIN` から `COMMIT` までと、返事を待たずに
  続けて送った文は、1 つの取引になる。`SAVEPOINT` も使える。
- 取引はどれも直列化可能で、`SET TRANSACTION` でほかの分離水準を頼んでも変わらない。先を越された
  取引は `40001` で失敗するので、最初からやり直す。`READ ONLY` の取引は 1 つの時点を読み、
  失敗してやり直すことがない。
- 一意の重なり(`23505`)は、取引の中では `COMMIT` のときに分かる。
- `CREATE TABLE` や `CREATE INDEX` などの宣言も、取引の中でほかの文と一緒にでき、`ROLLBACK` で
  なかったことになる。先に入っている行が多い表(約 6 万行から)を変える宣言は 1 つの取引に
  収まらないので、取引の外で 1 文だけで送る。
- `ALTER TABLE` は、`ADD`・`DROP`・`ALTER COLUMN` をカンマで並べて 1 文にでき、全部できるか
  1 つもされないかになる。`ALTER COLUMN` では型・`NOT NULL`・`DEFAULT` を変えられる。型を変えると、
  入っている値は `CAST` と同じように変わる(`USING` はまだない)。列の型を変える文と、変更を並べた
  文は、入っている行が多い表(約 6 万行から)ではできない。
- `now()` と `current_date` などは、取引の始まりの時刻を答える。列の `DEFAULT` にも書ける。
- `SET TimeZone = 'Asia/Tokyo'` で、接続の時計を合わせられる(初めは `UTC`)。`timestamptz` の表示、
  日付や文字との変換、`extract` などが、その時計で答える。保存する時刻と索引は UTC のままで、
  変えても答えの行は変わらない。`CHECK` の中と、`DEFAULT` に文字で書いた日時は、いつも UTC で読む。
- `AT TIME ZONE 'Asia/Tokyo'`・`timezone(…)` と、`date_trunc` の 3 つめの引数で、よその時刻に直せる。
  タイムゾーンの規則は Oleaph DB に組み込んだものを使うので、どのノードも同じ答えになる。
- 期間は「1 日」と「24 時間」を区別しない。`timestamptz` に足すと丸 1 日ごとに日付が進み、夏時間の
  変わり目でも時刻は同じになる(PostgreSQL の `interval '1 day'` と同じ)。
- 使える型は、整数、`real`、`double precision`、`numeric`、`text`、`boolean`、`bytea`、`uuid`、
  `jsonb`、日付と時刻、`interval` と、それらの配列。
- `json` と `jsonb` は同じ型で、キーの順と余分な空白は残らない。`->`、`->>`、`#>`、`@>`、`?` などの
  演算子と、`jsonb_set` や `jsonb_agg` などの関数がある。GQL では型を `JSON` と書き、中の値を
  `n.doc.title` のように読む。`jsonb_array_elements`・`jsonb_each`・`jsonb_to_recordset` などは
  文書から行を作り、`row_to_json(t)` や `jsonb_agg(t)` は表 `t` の行をそのまま文書にする。
  `UNIQUE` と `PRIMARY KEY` にはできず、`jsonpath` はまだない。
- 数(`round`、`trunc`、`greatest` など)、文字列(`concat`、`substring`、`split_part`、
  `regexp_replace`、`format` など)、日時(`date_trunc`、`extract`、`age`、`to_char`、`to_date`
  など)、配列(`array_append`、`array_position` など)のよく使う関数があり、PostgreSQL と同じ
  答えを返す。`::text` や `||` で文字列にした値の書き方も同じになる。`to_char` の数の書式の
  `EEEE`・`RN`・`V` と、`random` などはまだない。
- 結合は `JOIN`・`LEFT`・`RIGHT`・`FULL`・`CROSS`・`NATURAL` と、`ON`・`USING`、括弧でまとめた
  形を書ける。
- 集計には `count`・`sum`・`avg`・`min`・`max` のほか、`stddev`・`variance` とその仲間、`bool_and`・
  `bit_or` などがある。整数の `stddev` と `variance` は `numeric` でなく `double precision` で返る。
- ウィンドウ関数(`row_number`、`rank`、`lag`、`first_value`、`ntile` など)と、集計の `OVER` が
  使える。`PARTITION BY`・`ORDER BY`・`WINDOW` 句と、`ROWS`・`RANGE`・`GROUPS` の枠を書ける。
- `psql` の `\d` や ORM が表の形を読むシステム表(`pg_catalog` と `information_schema`)にも答える。
- まだ支えていないもの: `COPY`、`LISTEN`、SQL の `DECLARE CURSOR`。

### アプリから外へ HTTP で呼ぶ(outcall)

書く呼び出しの手続きは HTTP の依頼(メソッド・URL・ヘッダ・本文・応答の上限・応答を受ける
手続き・その接頭辞と文脈)を出せる。依頼は呼び出しの書き込みと一緒にシャードの outbox に入り、
リーダーが 100 ms ごとに送って、応答(または時間切れ・拒否・上限超え・失敗)を新しい命令として
合意にかける。適用時にその命令が受け手の手続きを呼ぶ(全レプリカが同じ応答を見る)。

- 送るのはリーダー 1 台。リーダーが替われば次のリーダーが送り直すので、各依頼は
  `Idempotency-Key`(依頼の番号)を付けて送る。受け側はこれで重複を捨てる。
- 宛先は名前空間の `outcalls` が挙げたホスト(とポート)だけ。名前を引いた先が内部の
  アドレス(このマシン・私的ネットワーク・リンクローカルなど)なら断る。内部へ呼ぶには
  宛先をアドレスそのもので挙げる。
- 応答は 10 秒で時間切れ、本文が依頼の上限を超えれば上限超え。読むだけの呼び出し・
  アプリでない呼び出しは依頼を出せない。
- BFT の名前空間では、どの 1 台の言うことも信じない。まず f+1 台が同じ依頼を送り、それぞれ
  署名した応答をブロックに載せ、f+1 台の応答が一致したらアプリに渡す。一致しないか 3 秒待っても
  そろわなければ残りの台も送る。それでも f+1 台がそろわないとき(全員が違う応答を得たか、
  最初の応答から 30 秒)は「不一致」(`Disagreed`)を渡す。比べるのはステータス・本文・
  `content-type` だけで、他のヘッダはアプリに届かない。同じ番号の依頼が複数台から届くので、
  書き換える依頼は `Idempotency-Key` を見るサーバーにだけ送る。時刻や乱数を含む応答は一致しない。
  応答は 1 MiB まで。依頼の中身は委員会の全員に見えるので、秘密の鍵を入れない。

## BFT シャードを動かす(試作)

負荷の高い委員会では、ノードは UDP の送受信バッファを 8 MiB まで求める。Linux は
`net.core.rmem_max`・`net.core.wmem_max` を上限に削るので(既定は約 200 KiB)、別機で
動かすときは上げておく。足りないと混んだときにデータグラムが落ち、書き込みが待たされる。
`CAP_NET_ADMIN` を持つノードはこの上限を超えて確保する。`--bft` で動かすノードは、受信側が
足りないと起動時に標準エラーでそう知らせる。

```sh
sysctl -w net.core.rmem_max=8388608 net.core.wmem_max=8388608
```

BFT シャードは委員会ファイル(charter)で始める。全メンバーに同じファイルを配り、
`--bft <file>` で起動する(複数可)。charter は最初の委員会だけを決め、以後は変えない。
委員会の変更は下の「委員会を変える」の手順で委員会自身が決める。投票鍵は
`oleaph key <dir> --vote <shard>` で表示する。投票鍵はシャードごと・エポックごとに乱数で
作り、`<dir>/votes/` に置く。次のエポックに入ると前の鍵を消すので、あとからノードに侵入されても、
過去の委員会の名で偽の履歴は作れない。消した鍵は戻らない。`votes/` をバックアップしたり、
古い内容に戻したりしない。

```text
shard 40
namespace 7 ledger
member 1 127.0.0.1:7001 <通信鍵> <投票鍵> alice
member 2 127.0.0.1:7002 <通信鍵> <投票鍵> bob
member 3 127.0.0.1:7003 <通信鍵> <投票鍵> carol
member 4 127.0.0.1:7004 <通信鍵> <投票鍵> dave
```

1 人の運営者が 2 つのメンバーを持つことはできない(4 台なら 1 台までの故障・不正に耐える)。
ジャーナルは `<dir>/bft/<shard>/` に置かれる。

`namespace <id> <名前>` 行があると、そのシャードは BFT 名前空間 `<名前>` のキー全部を
持つ。メタシャードのレプリカを持つメンバーが起動後に名前空間を登録簿へ記録する。クライアントは
同じ charter を渡して `oleaph client --charter <file> --namespace ledger ...` で読み書きする
(`oleaph redis` も同じ)。

メタシャードの記録には委員会の署名がないので、クライアントは BFT 名前空間の委員会・鍵・宛先を
そこから受け取らない。charter の最初の委員会から始めて、前の委員会が署名した交代の記録を
順にたどる。たどり着いた委員会は `<dir>/anchors/<shard>` に残し、次はそこから続ける。charter を
渡さないと、BFT 名前空間の読み書きはエラーになる。ノードの中の入口(`--redis`・`--http`・`--s3`)は
`--bft` の charter から始める。レプリカを持たない BFT 名前空間の charter は、ノードにも
`--charter <file>` で渡す。シャードが分割されたあとの行き先は登録簿の委員会が証明するので、
分割する名前空間には、登録簿の charter も `--charter` で渡す。

委員会ファイルは ID を固定するため、
メタシャードがまだ払い出していない名前空間 ID とシャード ID だけを受け付け、以後はその先の
ID を払い出す(使用中の ID より大きい値を選ぶ)。断られた理由は標準エラーに出る。
`namespace` 行がなければ、シャードは `default` の中の、クライアントが振り分けられない
シャードになる(クライアント経路でシャード ID を指定すれば読み書きできる)。

`keys files` 行があると、そのノードはシャードのキーをファイルに置き、最近変わった分だけを
メモリに持つ。メモリに載りきらない大きさのシャードのためのもので、読むときにファイルを読む分だけ
遅くなる。行がなければ全部をメモリに置く(どちらも再起動で失われない)。メンバーごとに違っていて
よく、起動し直すときに変えられる。

`archive <日数>` 行があると、`--archive` の記録をその日数より長く残す設定(`--archive-days`)の
ノードは起動しない。シャードから消したデータが、記録からもその日数で消えるようにするためのもので、
実際に消えるのは最大で約 1 日あとになる。行がなければ、何日残すかはメンバーごとに決める。
確かめるのは各ノード自身で、ほかのメンバーが写しを残していないことまでは保証しない。委員会を抜けた
ノードと、`--archive` を付けずに起動し直したノードの古い記録は自動では消えないので、手で消す。

### 委員会を変える

変更は提案ファイル(proposal)で出す。`epoch` は今の次(`committees` で分かる)、
`member` 行は新しい委員会の全員を書く(書かれなかったメンバーは抜ける)。残るメンバーも
エポックごとに新しい投票鍵へ移る。今の委員の誰か 1 人が `renew <shard>` を打つと、各委員が次の鍵を
シャードのブロックに載せ、その鍵を並べた提案ファイルのひな型が出る。鍵がまだ載っていない委員は
今の鍵のまま出るので、少し待って打ち直す。`<operator>` を運営者の名前に書き換え、入れ替えるなら
`member` 行を直す。新しく入るノードの投票鍵は、そのノードで `oleaph key <dir> --vote standby` を
打って表示する。同じ鍵のまま次のエポックへ進めるのは、耐えられる故障数までの台数に限る。

```text
shard 40
epoch 1
member 1 127.0.0.1:7001 <通信鍵> <投票鍵> alice
...
```

今の委員の各ノードで `endorse <file>` を打ち、出た `endorsement` 行をファイルに足す。
定足数がそろったら、誰か 1 人が `change <file>` で出す。新しいメンバーは同じ charter で
起動すれば、他のメンバーから追いつく。

### 多くの名前空間で 1 つのシャードを分け合う

小さな名前空間ごとにシャードを立てると、使わない間も費用がかかる。1 つの BFT シャードを
多くの名前空間で分け合うには、それらを載せるシャードと、名前とシャードを対応づける台帳の
シャードを立てる。台帳の charter には `steward <principal>` 行(載せるシャードを足せる人。
`oleaph key <dir> --caller` が表示する)、載せるシャードの charter には `shared <台帳のシャード>`
行を書く。2 つの委員会は、互いの `vouchers` を `amend` で信じておく。台帳と載せるシャードを別の
ノードに置くときは、各ノードに、自分が持たない側の charter を `--charter` で、その側の各ノードの鍵
(`oleaph key <dir>`)を `--client` で渡す。steward が台帳のノードのコンソールで
`tenant 90 share 91` を打つと、シャード 91 に載せられるようになる。

このとき台帳は、91 の委員会と、その宛先も覚える。91 の委員会が入れ替わると、台帳のノードが
前の委員会の署名した交代の記録を見つけて、書き足す。だから使う人に配る charter は台帳のものだけで
よく、クライアントは載せるシャードの委員会を台帳から知る。`tenant 90 shards` は、台帳が載せてよいと
するシャードと、それぞれのエポックを表示する。違う charter で `share` してしまったら、名前空間を
載せる前なら `tenant 90 stand 91` でやり直せる。1 つでも載せた後は、steward でも別の委員会には
替えられない。この仕組みより前に `share` したシャードにも、`stand` を 1 度打つ。

だれでも使えるようにするには、台帳と載せるシャードのノードを `--guests <n>` 付きで起動する。
`--client` で鍵を渡していない相手も、合わせて `<n>` 本の接続まで「客」として受け入れる。客に
できるのは、台帳を読むことと、自分の名前空間を開いて読み書きすることだけで、他人の名前空間は
読めない(`prepaid` に書いた principal は、払われた額の記録だけは読める)。1 つのシャードを
分け合わないほかの名前空間は、客には何も見せない。だれの名前空間かは caller 鍵で決まる。
クライアントが接続の最初の要求に、その鍵での署名を 1 度だけ添えるので、往復は増えない。
客がまとめて使えるメモリは 512 MiB、CPU はコア数の半分までで、1 つの IPv4 アドレス
(IPv6 は /64)からは 32 接続、64 MiB まで。`--client` で渡した相手とノードどうしの通信は、
この枠の外にある。

1 つの名前空間が書きすぎて、ほかを待たせることはない。名前空間ごとに毎秒 100 単位の枠があり、
超えた分は全員で分ける毎秒 1000 単位の余りから出る。余りも尽きると、その書き込みは断られ、
次の秒にまた書ける。書き込み 1 件が 1 単位で、長さ 1 KiB ごとに 1 単位増える。枠の大きさは
`shared <台帳のシャード> <名前空間ごと> <余り>` と書いて変えられる(全メンバーで同じにする)。

1 つの名前空間が置けるのは 32 MiB まで。いっぱいになると書き込みは断られ、読むのと消すのは
できる。消して空けば、また書ける。大きさは余りの後ろに `64MiB` のように書いて変えられる。

新しい名前空間は、載っている数が一番少ないシャードに置かれる。ただし、全員の分を合わせて
128 MiB の 85% まで埋まったシャードには置かず、余りの枠を使い切りそうなシャードは後回しにする。
どちらも台帳のノードが自分で気づく。全員の分の大きさは、さらに後ろに `1GiB` のように書いて
変えられる。

載せるシャードの charter に `prepaid <principal> <単価> <単価> <日数>` 行を足すと、使った分を前払いで
もらえる。単価は、1 単位あたりと、1 GiB を 1 秒置くあたり。その principal だけが、いくら
払われたかをシャードに伝えられる。1 兆 credit を 1 ドルとすれば、`prepaid <principal> 270000 54000 43`
で、書き込み 100 万件が 0.27 ドル、1 GB を 1 か月置くのがおよそ 0.13 ドルになる。

```sh
oleaph namespace --dir cashier --charter directory pay shop 5000000000000
oleaph namespace --dir me --charter directory balance shop
```

`pay` に書くのは、これまでに払われた合計。同じ合計を何度伝えても二重にはならない。残りが、
置いている分を `<日数>` だけ置き続ける費用まで減ると、書き込みは断られる。読むのと消すのは
できるので、その間に中身を取り出すか、また払えばよい。まだ 1 度も払われていない名前空間には
書けない。名前空間そのものも 2 KiB と数えるので、中身が空でも少しだけかかる。単価は、同じ台帳が
載せるシャードの間でそろえる。

払われなくなった名前空間は、何も書かなければそのまま残る。`prepaid` 行の最後にもう 1 つ日数を
書くと、残高が本当に 0 になってからその日数の後に、ノードが自分で消す(`… 43 90` なら 90 日)。
消えるまでの日数は `balance` に出て、その間に置いている分を払えば消えない。消え始めた後は、
払っても戻せない。

鍵は無料でいくつでも作れるので、そのままでは 1 人が名前空間をいくつでも開いて、名前と場所を
取り尽くせる。だれでも使える組では、台帳の charter に `opener <principal>` 行を足す。すると、その
principal だけが名前空間を開ける。ふつうは、支払いを受け取る `prepaid` 行の principal にする。受け取ったら、
払った人の principal(`oleaph key <dir> --caller` が表示する)を書いてその人のものとして開き、いくら
払われたかを伝える。開いた側は、書くことも消すこともできない。

```sh
oleaph namespace --dir cashier --charter directory open-for shop <principal>
oleaph namespace --dir cashier --charter directory pay shop 5000000000000
```

期限つきの値は、期限が切れるとすぐ読めなくなり、その後シャードのメンバーが見回って消す。消すまでは
置いている分に数え、消す分は使った分に数えない。

```sh
oleaph namespace --dir me --charter directory open shop
oleaph client --dir me --charter directory --namespace shop put apple red
oleaph namespace --dir me --charter directory erase shop
```

開いた名前空間は `--dir` の鍵の持ち主のもので、書けるのも消せるのもその鍵だけ。クライアントは
自分だけのシャードと同じように読み書きし、キーの範囲の外は見えない。使えるのはキーの読み書きと、
その名前空間の中で済むトランザクション。グラフ・アプリ・ほかの名前空間とのトランザクションは
まだ使えない。`erase` は中身をすべて消し、元に戻せない。

載せるシャードが 2 つ以上あれば、混んだシャードの名前空間は、空いたシャードへひとりでに移る。
混んだとみなすのは、余りの 8 割を 1 分の間に使ったとき。そのとき余りを一番使った名前空間を、
一番空いたシャードへ移す。移してもほとんど楽にならないとき、たとえば 1 つの名前空間だけで
混んでいるときは、移さない。1 度移したら、次に移すまで数分は様子を見る。

全員の分の 90% まで埋まったシャードからも、名前空間を 1 つずつ、余裕のあるシャードへ移す。
選ぶのは、移せば元のシャードが 80% を下回るもののうち、一番小さいもの。写す量が少なくて済む。
移した先も 80% を下回るときだけ移す。

移すより速く埋まるときに備えて、90% を超えると、1 つの名前空間が置ける量も残りの空きに合わせて
縮む(95% なら半分、100% ならゼロ)。多く持つ名前空間から書き込みが止まり、少ししか持たない
名前空間は書き続けられる。空きが戻れば、置ける量も戻る。

steward は、混んでいなくても、台帳が載せてよいとする別のシャードへ移せる。

```sh
oleaph namespace --dir steward --charter directory move shop 92
```

中身・持ち主・使った量はそのままで、クライアントは設定を変えずに新しい場所を見つける。移る間は
読めるが書けない。その時間は中身を写す間だけで、小さな名前空間なら 1 秒に満たない。ノードが
ひとりでに移すときも、台帳のノードのコンソールで `tenant 90 move 3 92` と打ったときも同じ(3 は
`tenants 90` で見える番号)。移すと決めた台帳のノードが、その場で最後まで運ぶ。途中で止まっても、
打ち直せば続きから進み、打ち直さなくても、ほかのノードが見回りで終わらせる。

大きくなった名前空間には、1 つのシャードを丸ごと使わせることができる。ほかの名前空間が載っていない
シャードを選び、steward が予約する。

```sh
oleaph namespace --dir steward --charter directory reserve shop 93
```

名前空間は `move` と同じように移り、そのあと 93 には、ほかの名前空間を開くことも移すこともできない。
混雑や空きを理由に、ひとりでに移すこともない。93 は先に `share` しておかず、
`tenant 90 stand 93` だけ打っておけばよい。台帳のノードの
コンソールで `tenant 90 reserve 3 93` と打っても同じ。どれだけ書けて置けるかは、いつもどおり
93 の charter の `shared` 行で決める。予約をやめるには、名前空間を共有のシャードへ `move` してから、
`tenant 90 share 93` と打つ。

### 全体の登録簿(s0)とクライアントの振り分け

BFT を使う構成では、全体の登録簿を持つ BFT シャード(全体 s0)を 1 つ立てる。登録簿には
運営者、ノード、BFT シャードの委員会と宛先、名前空間の名前、Mix の許可、運営者ごとの
領域メタの宛先が、版つきで記録される。charter に `registry` 行を足すと、そのシャードが
登録簿になる。

```text
shard 90
registry
member 1 127.0.0.1:7001 <通信鍵> <投票鍵> alice
...
```

登録簿への記録は登録ファイル(registration)で行う。どれも同じ流れで、ファイルを
書き、署名する人が各自のノードで `vouch <file>` を打って出た行を足し、登録簿の
メンバーの誰かが `register <file>` で出す。

1. **運営者の参加**: `registry 90` と `operator <鍵>`(`oleaph key <dir> --caller-key`)。
   登録簿の委員会の定足数(`vouch` 行)と運営者本人(`signature` 行)が署名する。
2. **ノードの登録**: `node <id> <登録鍵> <運営者> <地域> <データセンター> <コア数> <メモリ GiB> <Mbit/s>`
   (登録鍵は `oleaph key <dir> --enrolment`、運営者は `oleaph key <dir> --caller`)。運営者が署名する。
   登録されたノードは、次に座る席で使う投票鍵を自分で登録簿に載せる(10 秒ごとに確かめる)。
   登録簿に `writer` 行があるときは、各ノードの `--caller` も挙げておく。委員会に座れるのは登録された
   ノードだけで、1 運営者 1 席。地域・データセンター・容量は運営者の申告で、要件の検査に使う。
3. **BFT 名前空間の憲章**: そのシャードの charter の中身(`shard`・`namespace`・`member`)を
   `registry 90` の下に書く。シャードの最初の委員会の全員(`endorsement`、登録鍵で
   署名する)と、登録簿の委員会(`vouch`)の定足数が要る。以後の委員会の変更も、提案ファイルの中身と `endorsement` 行を
   そのまま登録する。
4. **CFT 名前空間の名乗り**: `namespace <id> <名前> <運営者>`。運営者が署名する。名前と id は
   BFT と CFT で共有し、二重には払い出されない。
5. **領域メタの宛先**: `region <運営者> <通し番号>` と、`entry <id> <addr> <通信鍵>` を
   1〜16 行。運営者が署名し、通し番号が前より大きいものだけが置き換わる。
6. **委員の要件**: `requirements <通し番号> <コア数> <メモリ GiB> <Mbit/s> <地域の上限> <DC の上限>
   <差 %> <最少の番> <停止の番> [<分割の大きさ> [<鍵の期間>]]`。上限は `any`・`faults`(委員会が耐える故障数まで)・数。
   登録簿の委員会の定足数(`vouch` 行)が署名し、通し番号が前より大きいものだけが置き換わる。
   以後に座る委員会(憲章・委員会の変更)は要件を満たさないと記録されない(同じ顔ぶれのまま鍵だけ
   替える変更は別)。続く 3 つは入れ替えの判定(既定 50・8・3)。分割の大きさは、シャードがそれを
   超えたら分割する値で、`128MiB` のように書く(既定 128 MiB)。鍵の期間は、委員会が同じ鍵のまま
   続ける長さで、`7d`・`12h` のように書く(既定 7 日)。
7. **ノードの宛先**: `listen <ノード> <通し番号> <addr> <通信鍵> <運営者>`。運営者が署名し、
   通し番号が前より大きいものだけが置き換わる。宛先があり、投票鍵を
   載せた待機ノードだけが入れ替えの後任になる。

`registry 90` は登録簿にあるシャードの委員会と宛先を表示し、`find <charter> <名前>` は
クライアントと同じ道筋で名前空間の場所を引く。`replacements <シャード>` は、そのシャードの
委員の直近の番を要件の入れ替え判定にかけ、止まった(`stopped`)・遅れた(`lapsed`)委員と、
その席に座れる待機ノード(要件を満たすもののうち、委員会と外れるメンバーから引いたくじで決まる 1 台)を表示する。登録簿に従うシャードの委員は、
10 秒ごとに止まった委員(直近の番を続けて逃し、ほかは守れている)を探し、登録簿の証明つきの
読み取りで後任を引いて、その委員会の変更をシャードのブロックで endorse する(`replace <シャード>`
で手動でも出せる)。止まった委員がいなくても、鍵の期間が過ぎたら、同じ顔ぶれで次の鍵に替える
変更を同じように出す。投票鍵をなくした委員はブロックで次の鍵を出せないので、登録簿に載せた鍵で
席に戻る(一度の変更で戻れるのは、委員会が耐える故障数まで)。委員会の定足数が同じ変更を endorse した時点で、各委員がその変更を出し、
委員会が入れ替わる。登録簿の委員会のメンバーは、登録簿にある各シャードの委員会の変更を
そのシャードの委員から聞き、変更証明を確かめて登録簿に記録する(手動の `register` も使える)。
登録簿のレプリカを持たないノードには、登録簿の charter を `--charter` で渡す。登録簿の側のノードには、
そのノードの鍵を `--client` で渡す。
登録簿のシャード(s0)自身の最初の委員会は最初の記録と一緒に登録簿に書かれるので、s0 の委員も
同じように、自分のレプリカの登録簿を読んで止まった委員を入れ替え、その変更を記録する。

```text
find registry ledger   # ledger is ns7, kept by s40 in epoch 0 with members 1@127.0.0.1:7001
find registry logs     # logs is ns5, run by <運営者> with region meta 1@127.0.0.1:7101
```

クライアントは `--charter <登録簿の charter>` を付けると、名前空間を登録簿で名前から引く
(`--peer` は省ける)。登録簿にない名前は `--peer` の地図で探す。信じるのは charter の最初の委員会だけで、
登録簿の委員会の変更は、前の委員会の署名をたどって確かめる。読んだ記録は、委員 1 台の
証明か f+1 台の一致で確かめる。BFT 名前空間ならそのシャードの委員へ、CFT 名前空間なら
運営者の領域メタの地図に従って送る。

```sh
$K client --dir client --charter registry --namespace ledger put a 1
$K client --dir client --charter registry get a in ledger
```

開発の決まりと品質ゲートは [CLAUDE.md](CLAUDE.md) を参照。

## 記録して、好きな時点に戻す

`--archive` を付けたノードは、確定した変更を 10 秒ごとに、書き込みが多いときはもっと早く保管場所へ送る。間違った書き込みや
全台の故障のあとでも、記録のある期間の好きな時点の状態から、新しいクラスタを始められる。
動いているクラスタは巻き戻さないので、時刻を間違えても元のデータは残る。

```sh
# 全ノードに同じ保管場所を渡す。
oleaph run … --archive /backup/oleaph --metrics 127.0.0.1:9100
# S3 互換のバケットでもよい。鍵のファイルの中身は`<ID> <秘密> [<リージョン>]`。
oleaph run … --archive https://s3.example.com/backups/oleaph --archive-keys s3.key

# 戻せる期間を見る。
oleaph archive /backup/oleaph
# その時点の状態で、新しいクラスタを始める。
oleaph run --id 1 --dir new1 --listen 127.0.0.1:7001 --restore /backup/oleaph --at 2026-12-23T15:00:00+09:00
```

- 保管場所は、全ノードから届き、ノードとは別の機械にあるものにする。
- 戻せるのは 7 日前まで。`--archive-days <日数>` で変えられる。古い記録は 1 時間ごとに消える。
- 新しいクラスタは 1 台で始まり、全シャードを持つ。他のノードは `add` と `promote` で足す。
  記録を続けるなら、別の保管場所を渡す。
- 書き込みは記録を待たない。全台を同時に失うと、最後の約 10 秒の書き込みは戻らない。
- **記録には、データの中身がそのまま入る。** 保管場所を他の人も読めるなら、次のように暗号化する。

### 記録を暗号化する

`--archive-seal` に鍵のファイルを渡すと、ノードは記録を暗号化してから送る。保管場所の持ち主にも、
中身は読めず、書き換えれば復元や検査のときに分かる。

```sh
# 鍵のファイルを作り、全ノードに同じものを置く。
oleaph seal archive.seal
oleaph run … --archive /backup/oleaph --archive-seal archive.seal
# 記録を見るときも、戻すときも、同じファイルを渡す。
oleaph archive /backup/oleaph --archive-seal archive.seal
```

- **鍵のファイルを失うと、記録は二度と戻せない。** 次の「復旧専用の鍵」を作っておく。
- 暗号化は、空の保管場所から始める。暗号化していない記録の続きには送れない。
- 隠せないものもある。ファイルの大きさと数、送った時刻、シャードの番号である。また、消すことや
  古いファイルに戻すことは防げないので、保管場所の側で上書きと削除を禁じるとよい。

**復旧専用の鍵**は、ノードにも保管場所にも置かず、オフラインで持っておく鍵である。ノードは、
ふだんの鍵の写しをこの鍵でしか開けない形にして、記録と一緒に送る。ふだんの鍵を替えても、
復旧専用の鍵はそのまま使える。

```sh
# 作る。--split 2/3 なら 3 つのファイルに分かれ、どれか 2 つで開ける。分けなくてもよい。
oleaph recovery safe --archive-seal archive.seal --split 2/3
# 鍵のファイルを失ったら、記録から取り戻す。
oleaph recover /backup/oleaph --recovery safe.1 --recovery safe.3 --to archive.seal
```

- 作ったら、`safe.1`〜`safe.3` を別々の人か場所に預け、このマシンからは消す。印刷して手で
  打ち直してもよい。打ち間違いは見つかる。
- `archive.seal` にも 1 行足されるので、全ノードに配り直して再起動する。
- 記録が送られたら一度、その後は 3 か月に 1 回ほど、`oleaph recover` で別のファイルに取り戻し、
  それで `oleaph archive` が通ることを確かめる。終わったら、そのファイルと預けた鍵の写しを消す。
- 預けた鍵が漏れたら、記録は読まれるものと考え、復旧専用の鍵を作り直す。`archive.seal` の
  古い `recovery` の行を消し、ふだんの鍵も下の手順で替える。

ふだんの鍵を替えるには、次の順に進める。どの段階でも記録は止まらない。

1. `oleaph seal archive.seal` をもう一度実行する。新しい鍵が末尾に足される。
2. そのファイルを全ノードに配り、1 台ずつ再起動する。
3. 新しい鍵の行を先頭に移し、もう一度配って再起動する。ここから新しい鍵で送る。
4. 10 分以上待ってから `oleaph reseal /backup/oleaph --archive-seal archive.seal` を実行する。
   残りの記録が新しい鍵で暗号化し直される。
5. `the other keys can go` と出たら、古い鍵の行を消す。

### 記録が続いているかを見張る

記録が失敗しても、データベースは動き続ける。失敗はノードの画面にも出るが、`--metrics` の
ページで見張っておく。

| 値 | 意味 |
| --- | --- |
| `oleaph_archive_sent_timestamp_seconds` | そのノードの分を全部送れた、最後の回が始まった時刻。失敗が続くときも、送信が止まったままのときも進まない |
| `oleaph_archive_rounds_total{result}` | 送った回数。`ok` か `failed` |
| `oleaph_archive_checks_total{result}` | 記録から本当に戻せるかを確かめた回数。`sound` は戻せた、`unsound` は戻せない期間があった、`failed` は確かめられなかった |
| `oleaph_archive_trims_total{result}` | 古い記録を消した回数。`ok` か `failed` |

Prometheus の警告の例:

```yaml
- alert: OleaphArchiveBehind
  expr: time() - oleaph_archive_sent_timestamp_seconds > 300
- alert: OleaphArchiveUnsound
  expr: increase(oleaph_archive_checks_total{result="unsound"}[1h]) > 0
```

`unsound` が出た期間は、`oleaph archive` でも分かる。

### BFT の名前空間を戻す

委員会のメンバーは、それぞれ自分の保管場所に記録する。戻すときは、新しい名前空間として始める。

1. 各運営者が、自分の記録から状態を取り出す。記録は元の charter と照合されるので、他の
   メンバーを信じる必要はない。

   ```sh
   oleaph rewind /backup/oleaph --charter old.charter --at 2026-12-23T15:00:00+09:00 --to restored/
   ```

2. 出てきた `restored <ハッシュ>` の行を、運営者どうしで比べる。同じはずである。
3. 新しい charter を作り、その行を足す。シャード番号は元と違うものにする。
4. charter を `restored/` に置き、全メンバーが `--bft` に渡して始める。

名前空間が分割されていて 1 人の記録では足りないときは、複数のメンバーの保管場所を並べて渡す。
全体の登録簿(s0)は戻せないので、空から始める。

## バケットをほかの場所にも写す

S3 の入口(`--s3`)で使うバケットを、クラスタの外の置き場にも写しておける。置き場は、
S3 互換のバケット(Backblaze B2、Storj、Fil One など)か、Filecoin か、ディレクトリ。クラスタを丸ごと
失っても、置き場 1 か所と鍵のファイルがあれば戻せる。

写すのはノードではなく `oleaph keeper` という別のプログラムで、バケットの持ち主が動かす。
置き場との契約、置き場に入る鍵、暗号化の鍵のどれも、ノードの運営者に渡さなくてよい。

```sh
# 暗号化の鍵を作る。失うと戻せないので、写し係とは別の場所にも控える(上の「記録を暗号化する」と同じ形)。
oleaph seal keep.seal
# 置き場のファイル。1 行に 1 か所、「<名前> <URL かディレクトリ> [<アクセス鍵のファイル>] [every <分>]」。
# every を付けた場所には、写し係が回ってきても、前の写しからその分数がたつまで写さない。
cat > places <<'END'
b2  https://s3.us-west-004.backblazeb2.com/my-bucket/oleaph  b2.key
nas /mnt/nas/oleaph
END
# どのバケットをどこに写すかを決める。at を付けなければ、今の写し先と写しの中身を見るだけ。
oleaph keep photos at b2 at nas --dir client --peer 1=127.0.0.1:7001,$K1
# 写し続ける。既定は 1 時間ごと。--once なら 1 回だけ写し、写せない所があれば失敗で終わる。
oleaph keeper places --seal keep.seal --every 30 --dir client --peer 1=127.0.0.1:7001,$K1
```

- アクセス鍵のファイルの中身は`<ID> <秘密> [<リージョン>]`。消す権限のない鍵でよい。
  写し係が乗っ取られても、それまでの写しは消されない。
- 写し先は 2 か所以上にして、運営する会社も分けるとよい。1 か所が一部を失っても、戻すときに
  ほかの場所から補う。
- 写し係は、写しに行くたびに写しの一部を読み戻し、消えたり壊れたりしたファイルを見つけると、ほかの
  場所から補う。480 MiB までの写しなら 30 日で全部を読む。それより大きい写しでは、30 日ごとに 480 か所
  を抜き取り、1 % が失われていれば 99 % の見込みで見つける。
- 写しは、ある瞬間を切り取ったものではない。写している間に変わったものは、前か後のどちらかで入る。
- 古い写しは、下の `oleaph prune` を動かすまで残る。それまで置き場の使用量は、変えた分だけ増えていく。
- 消したり上書きしたりで隙間の多くなったファイルと、小さなファイルは、写し係がときどき(遅くとも 30 日に
  1 度)クラスタから読み直してまとめ直す。

Filecoin には、仲介の会社を挟まず、事業者に直接預けられる。事業者がファイルを持ち続けていることを、
チェーンが毎日確かめる。

```sh
# 「filecoin://<mainnet か calibration>/<事業者の番号>/<好きな名前>」。鍵のファイルは要る。
echo 'fil filecoin://mainnet/4/photos fil.key' >> places
# 鍵のファイルの中身は「<支払う口座のアドレス> [<鍵>] [<チェーンのノードの URL>]」。
```

- 先に、支払う口座から Filecoin Pay に USDFC を預け、支払いを `FilecoinWarmStorageService` に
  任せておく。[Synapse SDK](https://github.com/FilOzone/synapse-sdk) などでできる。
- 鍵は、口座そのものの鍵ではなく、データの組を作る権限とファイルを足す権限だけを与えたセッション鍵に
  するとよい。その鍵では、お金も動かせず、写しも消せない。`oleaph prune` には消す権限も要る。鍵を
  書かなければ、読むだけになる。
- 預ける回数ごとに手数料がかかるので、`every` を付けなければ 1 日に 1 回だけ写す。
- 預けたお金が 60 日以内に足りなくなるときは、写し係が、いつまで払えるかを毎回の表示で知らせる。
  払えなくなって約 30 日たつと、事業者はファイルを消してよいことになる。
- 事業者は預かったファイルを誰にでも渡す。中身は暗号化してあるが、量と、書いた時刻は隠れない。
- `--archive` の行き先にはできない。小さなファイルが多く、手数料がかさむ。

写し係が止まっても、クラスタの動きには何も出ない。遅れは、バケットのシャードを率いるノードの `--metrics`
で見る。

| 指標 | 意味 |
| --- | --- |
| `oleaph_bucket_copy_asked{namespace,bucket,place}` | その場所に写すと決めたバケットごとに 1 |
| `oleaph_bucket_copied_timestamp_seconds{namespace,bucket,place}` | その場所の最後の写しが、いつの中身か |

Prometheus の警告の例(写し係が 1 時間ごとのとき。間隔の 3 倍で知らせる。1 日 1 回の場所は分けて書く):

```yaml
- alert: OleaphCopyBehind
  expr: time() - max by (namespace, bucket, place) (oleaph_bucket_copied_timestamp_seconds) > 3 * 3600
- alert: OleaphCopyMissing
  expr: oleaph_bucket_copy_asked unless on (namespace, bucket, place) oleaph_bucket_copied_timestamp_seconds
  for: 3h
```

写しを全部読み戻すときと、写し先を替えるときは、次のコマンドを使う。どちらも中身を開かないので、
暗号化の鍵は要らない。

```sh
# 全部のファイルを読み、壊れていれば失敗で終わる。--mend を付けると、ほかの場所から補う。
oleaph check places --mend
# b2 にあるものを、過去の時点も含めて nas にそのまま移す。途中で止まったら、もう一度打てば続きから。
oleaph carry places from b2 to nas
```

- 写し先を替えるには、新しい場所を `places` に足し、`oleaph carry` で写しを移してから、`keep` の
  場所を書き替える。古い場所にあるものは消えずに残る。
- `oleaph check` には、丸ごと消えたファイルは見えない。ほかの場所にあれば `oleaph carry` で補える。
- `oleaph check` と `oleaph carry` は、置き場から読んだ量だけ通信料がかかることがある。

古い写しは `oleaph prune` で消す。月に 1 度ほど動かすとよい。

```sh
# 過去 90 日のどの時点にも要らないものを消す。日数は --days で変えられる。
oleaph prune places.prune --seal keep.seal
```

- 消す権限のあるアクセス鍵が要る。写し係の鍵とは分けて、`places` とは別のファイル(ここでは
  `places.prune`)に書き、写し係とは別の機械に置くとよい。
- 最後に写した中身は、どれだけ古くても残る。消したバケットの写しも同じである。
- 消すものがある場所では、写しの途中のものが終わるのを 4 時間待ってから消す。その間、写し係はその場所の
  写しを休む。場所は 1 つずつ片付けるので、ほかの場所には写し続ける。

戻すときは、写しの名前と、必要なら時点を選ぶ。

```sh
oleaph kept places --seal keep.seal
# 5ae1… at b2: photos of default, 120 objects, 734003200 bytes, as of 2026-12-25T19:00:00.000000000Z
oleaph bring 5ae1… from places --seal keep.seal --at 2026-12-25T19:00:00Z to photos \
  --dir client --peer 1=127.0.0.1:7001,$K1
```

バケットがなければ作る。すでにある同じ名前のオブジェクトは上書きせず、中身が違うものを
一覧で知らせる。途中で止まっても、同じコマンドをもう一度実行すれば続きから戻る。

### データベースも丸ごと、長く残す

記録(`--archive`)で戻せるのは直近の 7 日だけで、記録の置き場も失えば戻せない。同じ写し係に記録を写させると、
クラスタ全体(キーもグラフもバケットの中身も)を、何年分でもほかの場所に残せる。

```sh
# 記録の最後の時点へ戻すのに要るファイルを写し続ける。既定は 1 日に 1 回。クラスタにはつながない。
# --as は、ほかの記録の写しと見分ける名前。
oleaph keeper places --seal keep.seal --archive /backup/oleaph --archive-seal archive.seal --as tokyo
# 戻すときは、まず写しを新しい場所へ、記録として取り出す。戻せる時点が表示される。
oleaph kept places --seal keep.seal
# 77c0… at b2: the archive of tokyo, 412 files, 734003200 bytes, as of 2026-12-26T03:00:00.000000000Z
oleaph bring 77c0… from places --seal keep.seal --at 2026-12-26T03:00:00Z --archive restored/
# it gives back 2026-12-26T02:58:11.000000000Z to 2026-12-26T03:00:00.000000000Z
# あとは上の「記録して、好きな時点に戻す」と同じ。
oleaph run … --restore restored/ --at 2026-12-26T03:00:00Z
```

- 戻せるのは、写したときの時点だけ。写しと写しの間の時点へは、記録が残っている 7 日のうちに戻す。
- 前の写しと同じ中身は送り直さない。
- 写しは `oleaph prune` を動かすまで残る。10 年残すなら `--days 3650` にする。
- 写しは `keep.seal` で閉じ直される。戻すときに `archive.seal` は要らない。取り出すときに
  `--archive-seal` を付ければ、取り出した記録もその鍵で閉じる。
- 記録に傷があって写しが全部はそろわないときは、その写しは作られず、失敗と表示される。前の写しは残る。
  記録の検査が `unsound` を出していたときは、写したうえで、そのことも表示する。
- 取り出したファイルがそろわなければ、`oleaph bring` は失敗で終わる。ときどき、別の機械で
  `--restore` まで試しておくとよい。
- BFT のメンバーは、それぞれ自分の記録を別の `--as` で写す。戻し方は「BFT の名前空間を戻す」と同じで、
  `/backup/oleaph` の代わりに、取り出した場所を渡す。

## ライセンス

[MIT](LICENSE-MIT) または [Apache-2.0](LICENSE-APACHE) のどちらかを選んで使える。

貢献されたものは、明示しない限り、Apache-2.0 の定めに従って同じデュアルライセンスで提供されたものとみなす。
