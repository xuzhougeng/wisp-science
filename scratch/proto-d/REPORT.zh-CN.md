# 原型 D 报告：工具版本的缓存键和探测协议

分支 `claude/proto-d-version-probe-da242b`，代码和原始结果在 `scratch/proto-d/`（未推送）。没有运行仓库自带的测试套件。

**标记**

- 【实测-本机】：在这台 macOS 27.0 / Apple silicon 上测得。
- 【实测-远端】：经用户批准，在一台真实的 Linux SSH 主机上用 `remote/` 下的两个脚本测得，详见第 2.4 节。
  - 主机是 CentOS 8、x86_64，位于局域网。
  - 工具都装在**本地 xfs** 上，**不在共享文件系统上**。另有 3 个 NFSv3 数据卷，但上面没有工具。
  - 没有模块系统，不是集群登录节点。
  - 在非登录 shell 的 PATH 里，23 个工具名只找到 6 个；生信工具只有 minimap2。
- 【实测-替身】：本机没有任何容器运行时（docker、podman、colima、lima、`container` 都不存在），这一类数据为零。
- 【文档】：来自官方文档或公开资料，无法验证。集群、共享文件系统上的工具、WSL 的内容仍属于这一类。
- 【推断】：由实测数据外推，没有直接测过。

---

## 0. 结论（先看这里）

1. **缓存键**：用 `(context, node_class, realpath, ino, size, mtime_ns, ctime_ns)`，不包含 `dev`。另外两类情况要扩展这个键：
   - 包装脚本和 jar 工具：附上被包装的目标文件（jar、`*-align-s` 等）的同一组 stat 字段。
   - 版本管理器的 shim（rustup、pyenv、asdf、mise 等）：完全不按路径缓存。
   - 依据：只用 (path, mtime, size) 时，在 3 种实测升级方式下会命中旧版本，返回错误结果；加上 ino 后剩 1 种；再加上 ctime 后为 0。代价是 ctime 带来的多余未命中（例如另一个环境链接了同一个包），这种情况用内容哈希复核就能消掉，不必重新执行工具。【实测-本机】
2. **来源顺序**：
   1. 容器镜像 digest；
   2. stat 键缓存；
   3. 包管理器元数据：conda-meta（含 pixi）、dist-info、R DESCRIPTION、Homebrew Cellar 路径、模块或版本化安装目录（推断级）、dpkg/rpm；
   4. 内容哈希，查跨上下文共享的 哈希→版本 表；
   5. 规则表探测；
   6. 受限的通用回退；
   7. 记为“版本未知”并写明原因。
3. **协议**：把检查合并进启动 Step 的那次 RPC，做成融合闸门（fused gate）。
   - 远端用约 5 次 fork 解析全部可执行文件，再和随脚本一起下发的允许键集合比对。
   - 全部命中：在同一次 RPC 里直接启动 Step，**不增加往返**。远端多花约 16 ms【实测-本机，本地 sh 替代 ssh】。Linux 远端上每次 fork+exec 只要 0.6 ms，按此估算约 5–10 ms【实测-远端的 fork 成本 + 推断】。
   - 远端主机上新建一次 ssh 连接约 154 ms；在已有连接上新开一个通道约 21 ms【实测-远端】。所以“融合进已有那次 RPC”和“另开一次”之间，代价相差的正是这一段。
   - 有未命中：在同一次 RPC 里只探测未命中的工具，不启动 Step，返回给客户端判断。代价是多 1 个 RTT，加上探测时间（原生工具约 20 ms，JVM 工具 1–5 s【文档】）。
4. **安全**：
   - 规则表之外**不要**再执行裸 `version` 这种形式。在 36 个已装工具上，它有 13 个出了问题：发起网络请求、读 stdin 挂住、把参数当文件、读取当前目录里的项目版本、启动 R 或 JVM 会话。【实测-本机】
   - `--version` 和 `-V` 也会出问题：bzip2 打印版本后把 stdin 压缩到 stdout，`sort -V` 读 stdin。
   - 必要条件：
     - stdin 关闭；
     - 新会话，没有控制终端；
     - 超时后用 SIGKILL 杀整个进程组；
     - cwd、HOME、TMPDIR 指向空的临时目录；
     - `RLIMIT_FSIZE=0`，遇到 SIGXFSZ 就去掉这个限制重试一次；
     - 输出截断到 64 KiB；
     - 只按规则声明的流和退出码解析；
     - 不执行项目目录内的文件，也不执行脚本；
     - 在 macOS 上用 Seatbelt 禁网。
5. **记录**：`step_tools` 里有两个互相独立的维度，必须分开存：
   - **basis**：这个 Step 有没有真的调用这个工具，取值 observed、declared、inferred；
   - **version_method**：版本是怎么知道的，取值 probe、conda-meta、dist-info 等，外加置信度。
6. **执行的观测优于命令行解析**：
   - macOS 上，Seatbelt 的 `process-exec* (with report)` 能看到 `bash run.sh` 里用变量调起的 bzip2，也能看到 `/usr/bin/git` 这个 shim 实际 exec 的是 Xcode 里的 git，额外开销约 25 ms。【实测-本机】
   - 它适合作为运行后 `step_tools` 的 observed 来源。运行前的闸门仍然只能依赖解析（inferred）和缓存。

---

## 1. Wisp 现在怎样在远端执行命令（读源码）

- **SSH**：`crates/wisp-runs/src/ssh_master.rs`。
  - 每个执行上下文保留一个长连接 `ssh <opts> <target> sh`。每次 RPC 用 heredoc 把脚本写进 `sh -s`，再用带 nonce 的标记取回退出码。
  - 一次 RPC 等于 1 个网络往返加远端执行时间。握手只在主连接建立时付一次。
  - 同一上下文的 RPC **串行**执行。源码注释写着 `RPCs serialize per host; fine while each RPC is a short script`。
  - RPC 超时后主连接被丢弃并重建，因为流已经失步。探测 RPC 的超时是 120 s（`context_probe.rs`）。
  - `ConnectTimeout=10`，密码登录走 ASKPASS。
- **SSH 上的 Run 和 preflight**：`run_context.rs`。符合条件的 `ssh … <command>` 也走同一个主连接（`eligible_payload`）。已有的 `preflight()` 处理 Python/R 的解释器和包握手，超时后会以翻倍的预算重试一次，这是版本检查的天然挂载点。
- **WSL**：每条命令都新起一个 `wsl.exe -d <distro> -- sh -lc …`，**没有持久连接**。每次调用都要付 `wsl.exe` 的启动开销。【源码】开销的数值没有测，本机不是 Windows。
- **结论**：每多一次 RPC，SSH 上就多 1 个 RTT，并且这段时间里同一上下文的其他 RPC（文件浏览、Run 轮询）都要排队；WSL 上就多一次 `wsl.exe` 启动。所以检查必须**并进**已有的那次启动调用，而且远端的时间必须设上限。

## 2. 往返代价和协议（Q1）

### 2.1 实测数字（本机，常驻 `sh` 加 Wisp 的分帧协议，相当于 RTT 为 0 的 SSH）【实测-本机】

| 操作 | 中位数 | 说明 |
|---|---|---|
| 空 RPC | 2.9 ms | 本地协议本身的开销 |
| 快速解析：2 / 5 / 10 / 30 个名字 | 13.0 / 16.4 / 21.2 / 40.6 ms | 约 11 ms 固定开销，加每个名字约 1 ms。`readlink -f`、`head -c 1`、`stat` 都是一次调用处理全部路径 |
| 完整解析：2 / 5 / 10 / 30 个名字 | 42 / 75 / 117 / 340 ms | 每个名字约 11 ms（魔数、shebang、conda 归属、jar 等，每项都要 fork）。只用于未命中的工具 |
| 融合闸门，4 个工具全部命中，加上启动 Step | 16.1 ms，1 次 RPC | 对比：两段式（先解析，再启动）在本地是 17.7 ms，但要 2 次 RPC |
| 探测 1 个原生工具 / 3 个 / 10 个混合 | 20.6 / 49 / 221 ms | 都走安全包装：FIFO、进程组、限额 |
| 探测 `java -version` | 32 ms | 只是 JVM 启动。gatk、picard、nextflow 这类会加载大 jar，代价高得多【文档：1–5 s】 |
| 升级后的闸门（未命中，conda-meta 和探测都给出 1.18，锁是 1.17） | 377 ms，退出码 98，Step 没有启动 | 其中大部分是 macOS 对新写入可执行文件第一次执行时的评估开销 |
| 重新锁定为 1.18 后的闸门 | 32 ms，直接运行 | |

macOS 上**第一次执行**某个二进制有明显的额外开销：node 602 ms、zstd 659 ms、pip3 554 ms、gcc（xcrun shim）414 ms，再次执行时降到 5–60 ms。这些数字可以作为本机冷启动的上界，但说明不了 Linux。【实测-本机】

### 2.2 远端预计增加的延迟（模型 = RPC 次数 × RTT + 远端执行时间）

数字为本机实测加上 RTT 假设【推断】。Linux 上 fork 更便宜，远端执行时间应低于本机【文档】。但共享文件系统上每次 stat 或 open 可能要等一次元数据往返，NFS 在局域网里通常是亚毫秒到数毫秒【文档】。

| 情况 | 额外 RTT | 远端执行时间 | RTT=1 ms（局域网） | RTT=20 ms（VPN/校园网） | RTT=100 ms（跨区） |
|---|---|---|---|---|---|
| 全部命中，融合闸门 | 0 | 约 15–40 ms | +15–40 ms | +15–40 ms | +15–40 ms |
| 全部命中，两段式 | 1 | 约 15–40 ms | +16–41 | +35–60 | +115–140 |
| 未命中，原生工具，有元数据或规则探测 | 1 | 约 50–250 ms | +50–250 | +70–270 | +150–350 |
| 未命中，JVM 工具，只能探测 | 1 | 1–5 s【文档】 | 约 +1–5 s | 约 +1–5 s | 约 +1–5 s |
| 会话预热（连接上下文后，在后台对项目工具清单做一次快速解析） | 1，不阻塞 Step | 约 20–40 ms | — | — | — |

- **每个 Step**：命中时代价接近 0（融合闸门）。未命中时多 1 个 RTT 加探测时间，而且每个 (上下文, 键) 只付一次，缓存存在 SQLite，跨会话保留。
- **每个会话**：连接后在后台预热一次，代价是 1 个 RTT 加几十 ms。之后对锁定工具的检查基本都命中。

### 2.2b 远端实测（一台真实的 Linux SSH 主机）【实测-远端】

用户批准后运行了 `remote/remote_bench.sh`（在远端执行）和 `remote/client_rtt.sh`（在本机执行）。原始输出只保留在 worktree 之外，脱敏后的结果在 `results/remote_linux.json`，由 `remote/ingest_remote.py` 生成：地址和用户名替换为占位符，`/opt/<site>/`，挂载来源已删除。

**主机是什么样的**

- CentOS 8，内核 4.18，x86_64，局域网地址。
- 解析到的 6 个工具全部在**本地 xfs** 上，经过符号链接：`/usr/local/bin` 指向 `/opt/<site>/…`，`/usr/bin` 经 alternatives 指向 rpm 安装的位置。
- 另有 3 个 NFSv3 数据卷（`hard`、`timeo=600`），挂载选项里**没有** `actimeo`、`noac` 或 `nocto`，即默认属性缓存 3–60 s，close-to-open 语义生效。这些卷上没有工具。
- **所以这台主机测不到“共享文件系统上的工具”这一情形**，3.6 节仍然只是文档结论。
- 没有模块系统（`module` 不存在，`MODULEPATH` 为空）。conda、mamba、pixi 在 PATH 里都不存在。
- 23 个工具名里只找到 6 个：minimap2、Rscript、python3、java、singularity、sha256sum。生信工具只有 minimap2。
- 注意：脚本是在 `ssh host sh -s` 这种**非登录、非交互** shell 里运行的，用户在 `.bashrc` 里初始化的 conda 不会生效。这台主机上 conda “不存在”，可能只是因为 PATH 不同。
  - 这一点本身就是结论：**解析必须在和 Step 相同的 shell 模式下进行**，同样的登录、交互设置和 setup 前缀。否则解析到的不是 Step 实际会用的那个文件。
  - Wisp 现在的 `Command` 载荷用的是 `"${SHELL:-sh}" -c`，属于非登录 shell【源码】。

**数字**

| 项目 | 远端实测 | 对照：本机 |
|---|---|---|
| 新建一次 ssh 连接（本机到远端，执行 `true`） | 中位数 153.6 ms（146–156，n=5） | — |
| 经 ControlMaster 复用：新 ssh 客户端进程 + 新会话通道（`true`） | 中位数 21.4 ms（18–27，n=20） | — |
| fork+exec `/bin/true` | 0.60 ms/次（200 次共 119 ms） | — |
| 探测 minimap2 `--version` | 第一次 8.0 ms，第二次 3.7 ms | 原生工具约 2–10 ms |
| 探测 python3 `--version` / Rscript `--version` | 4.8–4.9 ms / 3.5 ms | 6.6 ms / 2.5 ms |
| 探测 java 1.8 `-version` | 第一次 135 ms，第二次 70 ms | java 21：18 ms |
| `sha256sum`（coreutils）处理 37.5 MB 的 singularity 二进制 | 112 ms，约 335 MB/s | hashlib：约 2.9 GB/s |

- **RTT 没有直接测**：没有 ping，也不在批准范围内。
  - 复用通道的 21 ms 是上界，包括本机启动一个 ssh 客户端进程、开新通道、远端起 shell。
  - Wisp 主连接里的一次 RPC 不需要开新通道，只是在已有 stdin/stdout 上写一段脚本，应当更少【推断】。
  - 新建连接比复用多出约 130 ms，这就是每次检查如果单独建连接所要付的代价。现有主连接设计已经避免了它。
- 远端 fork 比本机便宜得多（0.6 ms），所以快速解析的远端执行时间预计只有约 5–10 ms【推断】。
- **哈希**：这台主机上 coreutils 的 sha256sum 只有 335 MB/s，处于文档估计“无 SHA-NI 快路径”的区间。一个 400 MB 的 jar 要约 1.2 s【推断】。这进一步说明哈希只能用在未命中路径上。不确定这个文件在测量前是否已在页缓存中。
- **mtime 语义**：
  - rpm 安装的文件（python3、java、singularity、sha256sum）：mtime = 包的构建时间，ctime = 安装时间，两者不同；
  - 源码编译安装在 `/opt/<site>/` 下的文件（minimap2、Rscript）：mtime = ctime。
  - 和 Homebrew 上看到的规律一致：mtime 的含义因安装方式而异，只能当作“有没有变”的信号。
- **版本能否从路径读出**：
  - Rscript（`R-4.2.0/`）和 java（rpm 的完整 NVR 写在 jvm 目录名里）可以从路径读出，路径模式和 rpm 元数据都能用；
  - minimap2 的路径 `/opt/<site>/minimap2/minimap2` 里没有版本，只能探测。
- **规则表核对**，见第 5 节：
  - minimap2 的正则在真实输出 `2.24-r1122` 上通过；
  - java 1.8 的 `1.8.0_302` 经 `java` 规范化得到 `8.0.302`，这条规范化规则第一次在真实输出上得到验证；
  - Rscript 4.2.0、python 3.6.8 均正确。
  - 局限：脚本把 stderr 并进了 stdout，所以这次**没有**验证规则里声明的输出流。

### 2.3 推荐协议

1. **客户端**：用 `cmdparse.py` 从命令行中取出可执行文件名。
   - 它会跳过 `time`、`nohup`、`env`、`srun`、`xargs` 等包装器。
   - 能识别 `conda/pixi/uv run`、`docker/singularity exec`、`module load`/`conda activate` 前缀，以及解释器加脚本、工作流引擎。
   - 解析结果的 basis 一律记为 inferred。
2. **客户端**：从缓存中取出该上下文和 node_class 下允许的键（版本和锁一致的那些），连同 Step 命令一起生成一个脚本。这个脚本就是**启动 RPC 本身**。
3. **远端快速路径**：
   - 依次执行 setup 前缀（`module load`、`conda activate`），然后 `command -v`；
   - 一次 `readlink -f` 处理全部路径；
   - 一次 `head -c 1` 打开每个文件，这会触发 NFS 的 close-to-open 属性重新校验【文档】；
   - 一次 `stat` 处理全部路径；
   - 用 awk 拼出键，和允许集合比对，全部命中就 `exec` Step。
4. **远端未命中路径**：
   - 只对未命中的名字做完整解析：魔数、shebang、conda-meta 归属、venv、同目录的 jar；
   - 只对有规则的工具探测；
   - 打印结果后 `exit 98`，**不启动 Step**。
5. **客户端**：解析探测结果和元数据，写入缓存，再和锁比较。
   - 一致：重发启动 RPC（第二次通常全部命中）。
   - 不一致：报告并阻止，用户可以重新锁定或改用别的环境。
6. **预算**：
   - 远端每次探测都要限时：原生工具 2–3 s，JVM 工具 15 s；
   - 整个闸门要有总预算，命中路径 3 s，未命中路径 10–20 s，必须**远小于** RPC 超时，否则超时会导致主连接被重建；
   - 超出预算的工具记为 `unknown(timeout)`，默认只警告、不阻止，除非锁设为严格；
   - JVM 工具应当先查元数据（jar manifest、conda-meta、启动脚本里的版本变量）。确实要执行时，不要占用共享主连接，改用独立的 ssh 会话或后台 Run，否则会阻塞同一上下文里的文件浏览和 Run 轮询。
7. **调度器**：
   - `sbatch` 一类作业里，闸门应该写进作业脚本，在计算节点上执行，因为登录节点和计算节点可能是不同的二进制（见 3.6）。
   - 提交前在登录节点上做的检查只作提示。
8. **WSL**：没有常驻连接，所以融合闸门在 WSL 上的收益最大：检查和 Step 共用一次 `wsl.exe` 调用。

## 3. 缓存键（Q2）

### 3.1 conda 式硬链接布局里的升级实验【实测-本机，APFS，在临时目录里构造】

文件：`hardlink_upgrade.py`，结果：`results/hardlink_upgrade.json`。“错误命中”指文件内容已经变了，键却没有变，缓存会返回旧版本。

| 场景 | (path, mtime, size) | + ino | + ino + ctime |
|---|---|---|---|
| S1：conda 升级（unlink 后重新硬链接新包，新的构建 mtime） | 正确未命中 | 正确未命中 | 正确未命中 |
| S2：同上，但新旧文件大小相同、构建 mtime 相同（可复现构建或 SOURCE_DATE_EPOCH） | **错误命中** | 正确未命中 | 正确未命中 |
| S3：另一个环境硬链接了同一个包文件（nlink 和 ctime 变化） | 正确命中 | 正确命中 | 多余未命中 |
| S3b：清理包缓存（nlink 减少） | 正确命中 | 正确命中 | 多余未命中 |
| S4：`cp` 直接覆盖环境里的文件 | 正确未命中 | 正确未命中 | 正确未命中 |
| S5：`cp -p` 覆盖，大小相同、mtime 相同 | **错误命中** | **错误命中** | 正确未命中 |
| S6：保留 mtime 复制到临时文件再 rename（rsync -a / install 的做法） | **错误命中** | 正确未命中 | 正确未命中 |
| S8：只改权限 | 正确命中 | 正确命中 | 多余未命中 |

其他观察：

- S4 通过硬链接写入会**连带改坏包缓存里的旧版本文件**（`pkgs_cache_corrupted: true`）。这正是 conda 先 unlink 再链接的原因。【实测-本机】
- 升级后的 mtime 是**新包的构建时间**，不是安装时间，可能比旧值更早（降级，或者新 build 构建得更早）。所以只能按相等比较，不能比较新旧。【实测-本机】
- APFS 克隆（`cp -c`，uv 在 macOS 上的默认链接方式）得到新的 inode，但**保留源文件的 mtime**。【实测-本机】
- APFS 的 mtime 精度是纳秒，两次写入间隔 1 ms 也能区分。【实测-本机】ext3、HFS+、FAT 和部分 NFS 服务端只有 1 s 或 2 s 精度。【文档】

### 3.2 真实包管理器的 mtime 语义（Homebrew，本机 386 个二进制，75 个 formula）【实测-本机】

- Mach-O 文件里，56 个保留了 bottle 的构建时间（mtime 早于安装时间），272 个的 mtime 等于安装时间。后者是重定位时被改写并重新签名的文件，例如 `Rscript` 保留了构建时间，`lib/R/bin/exec/R` 却是安装时间。
- 脚本文件里，40 个保留构建时间，18 个是安装时间。
- 386 个文件的 ctime 全部等于安装时间。
- **结论**：即使在同一个包里，mtime 的含义也不统一，不能把它当作版本信息，只能当作“有没有变”的信号。ctime 无法由用户设置，是更可靠的变化检测量。

### 3.3 包装脚本和 jar

- 构造的 picard 包装脚本在 2.27.5 和 3.1.1 两个版本里**逐字节相同**：哈希、大小、mtime 全部一样，只有 jar 不同。【实测-本机，构造的例子】因此对 `category = "jar"` 和包装脚本，键必须包含被包装的目标（jar 的 stat）。在 bioconda 的实际布局里，版本也常常体现在 realpath 的目录名里，例如 `share/picard-3.1.1-0/`【文档】。
- hisat2、bowtie2 的包装脚本会去 exec `*-align-s`，fastqc 的 Perl 启动脚本会拉起 JVM【文档】。规则表用 `side_effects` 标注了这些情况。

### 3.4 shim：同一个文件对应不同版本【实测-本机】

`~/.cargo/bin/rustc` 是 rustup 的 shim。realpath、ino、size、mtime 完全不变，只因为当前目录或环境变量不同，输出就不同：

| 情况 | `rustc --version` |
|---|---|
| 普通临时目录 | 1.99.0 |
| 目录里有 `rust-toolchain.toml`，channel 设为 1.99.1 | 1.99.1 |
| 设置 `RUSTUP_TOOLCHAIN=1.99.1` | 1.99.1 |

pyenv、asdf、mise、jenv、nvm 的 shim 是同一类问题【文档】。规则如下：

- 识别 shim：realpath 落在 rustup、pyenv、asdf 等目录，或者文件名就是这些管理器本身。
- 识别出 shim 后**不按路径缓存**。
  - 能问管理器的，就在 Step 的 cwd 和环境里问它，例如 `rustup which rustc`、`pyenv which python`，然后对它给出的真实路径走正常流程；
  - 不能问的，就在 Step 的 cwd 和环境里探测，并把配置文件（`rust-toolchain.toml`、`.python-version`、`.tool-versions`）的哈希和相关环境变量加进键里。
- 另外，规则表里还有一类会按 cwd 读项目文件的子命令（`uv version`、`npm version`），它们给出的是**项目的版本**，不是工具的版本（见第 4 节）。

### 3.5 哈希的代价【实测-本机】

| 文件 | 大小 | sha256（页缓存已热） | 未缓存读（F_NOCACHE）加 sha256 |
|---|---|---|---|
| 常见工具二进制（git、Rscript、bzip2、openssl） | 35 KB – 1 MB | 0.01–0.3 ms | 约 0.5 ms |
| uv / go / libjvm | 16–32 MB | 5.5–11 ms | 约 16 ms（10 MiB 那档） |
| librustc_driver / JDK modules | 83 / 141 MB | 29 / 49 ms | 约 87 ms（100 MiB 那档） |
| 合成文件 400 MiB（约等于 gatk local jar 的量级【文档】） | 419 MB | 143 ms | 424 ms |
| 合成文件 1 GiB | 1.07 GB | 352 ms | 716 ms |

- hashlib 的 sha256 约 2.9 GB/s，用的是 ARM SHA 指令；未缓存时约 1–1.8 GB/s，受 SSD 限制。blake2b 只有它的一半速度，md5 也不更快。
- `shasum -a 256` 命令行是 Perl 实现，固定开销约 10 ms，速度约 0.5 GB/s，远端如果用它会慢很多。
- 取 size 加首尾各 64 KiB 的部分哈希，固定在约 0.06 ms，与文件大小无关。
- Linux x86 有 SHA-NI 时 sha256 约 1.5–2 GB/s，没有时约 0.4–0.5 GB/s【文档】。在远端的 CentOS 8 主机上，coreutils `sha256sum` 实测为 335 MB/s【实测-远端】。
- 在 1 GbE 的 NFS 上读 400 MB 约需 3–4 s【文档/推断】。**所以哈希不能放在命中路径上**，只用于未命中路径上的复核，并且只哈希小于等于约 200 MB 的文件，更大的文件用部分哈希加 stat。

### 3.6 只能来自文档的部分：共享文件系统、集群、时钟【文档】

- **NFS 属性缓存**：
  - 客户端默认缓存文件属性 3–60 s（`acregmin=3`、`acregmax=60`），另一节点上的替换可能要过这么久才在 `stat()` 里看到。
  - close-to-open 语义规定 `open()` 时向服务端重新校验属性，所以协议在 `stat` 之前先 `head -c 1` 打开每个文件。
  - 用 `nocto` 或很大的 `actimeo` 挂载时，这个保证失效，过期时间可达 actimeo。
  - 远端测量脚本会读取实际的挂载选项（第 9 节）。
- **Lustre、GPFS（Spectrum Scale）**：通过分布式锁和令牌保持 POSIX 一致，`stat` 不应读到过期的元数据。
- **CVMFS**（集群软件仓库常用，例如 EESSI）：只读，内容寻址。发布以目录版本（catalog revision）为单位原子生效，但各客户端按 TTL 刷新，几分钟内不同节点可能看到不同的版本。
- **时钟偏差**：NFS 上的 mtime 通常由服务端时钟写入（WRITE），客户端显式 `utimes` 时则由客户端给值。缓存键**只做相等比较**，从不和“现在”或缓存时间比大小，所以时钟偏差不影响正确性。
- **dev 号**：NFS 的设备号在挂载或重启后会变，不同节点之间也不同，放进键里只会制造多余的未命中，所以不放。
- **同一路径在不同节点上是不同二进制**：
  - 登录节点和计算节点各自本地安装的 `/usr/bin/samtools`；
  - 按 CPU 微架构分目录的 EasyBuild 或 EESSI 软件树（同一个模块名，不同节点得到 zen3 版或 skylake 版）；
  - 按 CPU 指令集分派的工具，例如 bwa-mem2 会再 exec `bwa-mem2.avx512bw` 等文件。
  - 对策：node_class = 架构 + 操作系统 ID/版本；路径在本地文件系统上时再加主机名。在计算节点上执行闸门。CPU 分派类工具用 exec 观测（第 6 节）记录真正运行的那个文件。

### 3.7 推荐的键和查询顺序

```
L0 stat 键: (context_id, node_class, invoked_path, realpath, ino, size, mtime_ns, ctime_ns,
             extra = [被包装目标的同一组字段 … ] | shim 配置哈希)
```

查询顺序：

1. **容器**（Step 通过 `docker run`、`singularity exec` 运行，或者上下文本身就是容器）：
   - 键用镜像 digest（`docker image inspect` 的 Id 或 RepoDigest；SIF 用文件的 sha256，或 SIF 描述符）【文档】；
   - 版本先取镜像的 label 或 tag（例如 biocontainers 的 `samtools:1.17--h00cdaf9_0`），记为 declared；
   - 需要 observed 时，每个 digest 在容器里探测一次。
2. **L0 命中**：直接采用。
3. **只有 ctime 变了**（ino、size、mtime 都没变）：用内容哈希或 conda-meta 里记录的 `sha256`/`size_in_bytes` 复核，一致就沿用原版本，不执行工具。
4. **包元数据**，按 realpath 查：
   - 前缀里有 `conda-meta/`（conda、mamba、pixi）：用 grep 找出归属的 JSON，文件名就是 `name-version-build`；
   - 只有 `pyvenv.cfg`、dist-info 的 Python 环境；
   - R 包的 DESCRIPTION；
   - Homebrew 的 `Cellar/<formula>/<ver>/`；
   - 带版本号的安装目录（EasyBuild、Spack、`/opt/x/1.2/`，记为推断级）加 `LOADEDMODULES`；
   - 最后才查 `dpkg -S` / `rpm -qf`，每次约 50–200 ms【文档】。
5. **内容哈希**：查 哈希→版本 表。这张表跨上下文、跨节点共享，同一个二进制在第二台主机上不必再执行。
6. **规则表探测**，见第 4 节。
7. **通用回退**：条件很严格，见第 4.3 节。
8. **记为“未知”**并写明原因：`no-rule`、`unsafe-to-execute`、`script-in-project`、`broken`、`timeout`、`regex-miss`、`variable-command` 等。

元数据和探测结果不一致时，两者都保存。以探测为准（它代表实际运行的东西），并标记 `metadata_conflict`，常见原因是文件被就地覆盖。

## 4. 安全探测（Q3）

### 4.1 通用回退序列在 36 个已安装知名工具上的表现【实测-本机】

文件：`probe_matrix.py`，结果：`results/probe_matrix.json`。每种形式都单独执行，并用 Seatbelt 禁网、禁止写出临时目录、3 s 超时。

**按 `--version` → `-V` → `version` 的顺序执行，取第一个“退出码 0 且输出里有版本号”的结果：**

- **29 个正确**：Rscript、R、python3、python3.12、java、perl、ruby、node、npm、rustc、cargo、git、curl、openssl、rsync、jq、sqlite3、uv、pip3、zstd、xz、tar、gzip、make、clang、gcc、brew、grep、sort。
  - 其中 gzip（Apple gzip 487.0.1）、jq（`1.7.1-apple`）、sort（`2.3-Apple`）是厂商分支的版本号。
  - `gcc` 实际上是 Apple clang 的 shim。工具身份必须从输出判断，不能按名字判断。
- **1 个结果正确但有副作用**：bzip2。`--version` 打印版本后**把 stdin 压缩输出到 stdout**，退出码 0；stdin 不关闭时会一直挂住。
- **1 个结果错误**：ssh。`-V` 输出 `OpenSSH_10.3p1, LibreSSL 3.3.6`，通用正则取到的是 LibreSSL 的 3.3.6。
- **5 个没有结果**：
  - go 的 `go version go1.27.4` 不匹配通用正则；
  - awk 的版本号是 `20200816` 这种日期格式；
  - BSD 的 sed、find 没有任何版本参数，只能用操作系统的构建号作为版本；
  - micromamba 本身已损坏（缺少 dylib，SIGABRT）。

**其他形式的问题**。通用序列在前一种形式失败时就会走到它们：

| 行为 | 工具和形式 |
|---|---|
| 发起网络请求 | `curl version`（请求名为 version 的 URL），`ssh version`（解析主机名 version 并尝试连接） |
| 读 stdin（stdin 不关闭时挂住） | `bzip2 --version`/`-V`，`sort -V`，`awk version`，`grep version`，`sqlite3 version` |
| 把参数当作文件或执行任务 | `rsync version`（当作复制源），`sqlite3 version`（打开名为 version 的数据库），`node version`、`python3 version`（当作脚本执行），`java version`（加载名为 version 的类），`R -V`/`R version`（启动 R 会话，想写 /tmp，被沙箱拒绝） |
| 返回项目的版本，而不是工具的版本 | `uv version`（在 cwd 及**上级目录**里找 pyproject.toml，还可以 bump 版本），`npm version`（在包目录里会先列出项目版本） |
| 退出码 0，但数字错误 | `perl -V`（取到 `osvers=26.0`） |
| 失败输出里出现“版本号” | micromamba 的 dyld 报错路径里有 `2.10.0_3`，`python3.12 version` 的报错路径里有 `3.12`，`node version` 的堆栈信息里有 `v26.14.0` |

这里共有 13 个工具在 `version` 这一种形式下出问题（curl、ssh、rsync、sqlite3、awk、grep、node、python3、python3.12、java、R、uv、npm）。

**结论**：从通用序列里**删掉裸 `version`**。真正支持它的 git、go、cargo、openssl 都应该写成规则；`-V` 保留，但只在 stdin 关闭并满足 4.3 节的校验时使用。

### 4.2 故意构造的问题程序【实测-本机】（`safety_tests.py`，都是临时目录里自建的脚本）

| 程序行为 | 被哪条规则拦住 |
|---|---|
| 读 stdin | stdin 关闭后立即结束；不关闭时 3 s 超时 |
| 忽略参数直接开始计算（先写 result.txt，再 sleep） | 没有 FSIZE 限制时，靠超时 SIGKILL 结束（3 s），文件只写进临时 cwd；`RLIMIT_FSIZE=0` 时，第一次写就被 SIGXFSZ 杀掉（10 ms） |
| 把 `--version` 当输出文件 | 在临时 cwd 里留下名为 `--version` 的文件；FSIZE=0 时只能留下空文件 |
| 写 `$HOME/.toolrc` | HOME 指向临时目录，写入落在那里 |
| 从会话中脱离（fork + setsid） | 进程组 kill 杀不到它。macOS 27 的 `ps -E` **已经看不到其他进程的环境变量**，环境变量令牌法失效，只能按 argv 路径找到。Linux 上可用 `/proc/<pid>/environ` 令牌或 cgroup【文档】 |
| 输出 200 MB | 必须在远端用 `head -c` 截断，本原型的远端探测函数已经这样做 |
| 访问网络 | Seatbelt 的 `deny network*` 让它得到 EPERM |
| 打开 `/dev/tty` 提问 | setsid 之后没有控制终端，打开失败 |
| 忽略 SIGTERM | 直接用 SIGKILL |

真实工具在 `RLIMIT_FSIZE=0` 下的表现：java、Rscript、python、node、git、brew、uv 输出完全不变。但在远端风格的 sh 探测里，TMPDIR 也被改向后，`/usr/bin/git`（xcrun shim）要写缓存，被 SIGXFSZ 杀掉，退出码 153。去掉限制重试后得到 2.54.0。所以协议规定：**遇到 SIGXFSZ，去掉 FSIZE 限制重试一次**，cwd、HOME、TMPDIR 仍然隔离。【实测-本机】

Seatbelt 包装的固定开销约 4 ms（`/usr/bin/true`：1.7 ms → 5.9 ms）。【实测-本机】

### 4.3 安全规则

1. **哪些不执行**：
   - 项目根目录或 Step cwd 之下的文件；
   - PATH 里的相对目录（`.`）解析出来的文件；
   - 不可执行的文件；
   - 以 `#!` 开头的脚本。脚本改为读其中的版本变量（`script-var`），或者探测它的解释器；
   - realpath 落在 shim 目录的文件，按 3.4 节处理。
2. **怎么执行**：
   - 只用规则表里的参数；
   - 通用回退只用于 ELF 或 Mach-O 二进制，并且路径在系统目录或包管理器目录里，只试 `--version` 和 `-V`。
3. **运行环境**：
   - stdin 用 `/dev/null`，setsid 或新进程组，没有控制终端；
   - cwd、HOME、TMPDIR 指向新建的空临时目录；
   - 最小化环境变量：`LC_ALL=C`、`PAGER=cat`、`NO_COLOR`，关闭更新检查（`HOMEBREW_NO_AUTO_UPDATE`、`NXF_OFFLINE` 等）。
4. **限额**：
   - `RLIMIT_FSIZE=0`，遇到 SIGXFSZ 重试一次；
   - `RLIMIT_CPU`；
   - 墙钟超时：原生工具 2–3 s，JVM 工具 15 s，超时后对**整个进程组**发 SIGKILL；
   - 输出截断到 64 KiB。
5. **网络**：
   - macOS 用 Seatbelt 的 `(deny network*)`【实测】；
   - Linux 在允许无特权用户命名空间时用 `unshare -rn`【文档】；不允许时没有无特权的禁网手段，只能靠第 2 条。
6. **校验**：
   - 退出码必须在 `ok_exit` 中；
   - 只解析规则声明的那个流；
   - 版本号必须出现在规则正则锚定的位置。通用回退只接受前三行里、并且不在路径字符串中的版本号；
   - 失败输出里的数字一律不采信。
7. **优先使用元数据的情况**：
   - JVM 工具（gatk、picard、nextflow、fastqc、trimmomatic），因为启动慢；
   - 首次运行有副作用的工具：nextflow 首次运行会下载运行时到 `$NXF_HOME`【文档】；salmon 和 multiqc 会联网检查更新【文档】；
   - 包装脚本；
   - 已经损坏的工具：本机 micromamba 的元数据给出 2.10.0，但它无法运行。这时记为 `broken`，而不是“未知”。

## 5. 规则表（Q4）

格式（TOML，完整注释见 `rules.toml` 的文件头）：

```toml
[[tool]]
id = "samtools"                 # tools.name
names = ["samtools"]            # 对应的可执行文件名
category = "executable"         # executable | python-package | r-package | jar
probe.args = ["--version"]      # [] 表示不带参数执行（bwa）
probe.stream = "stdout"         # stdout | stderr | any
probe.ok_exit = [0]             # bwa 是 [1]
probe.timeout_ms = 2000
parse.regex = '(?m)^samtools (?P<version>\d+(?:\.\d+)+)'
parse.normalize = "dotted"      # dotted：取开头的数字和点；java：1.8.0_392 → 8.0.392；raw：原样
parse.components = { htslib = '(?m)^Using htslib (?P<version>\S+)' }
metadata = ["conda", "dpkg:samtools", "rpm:samtools", "brew", "path:/samtools/(?P<version>…)/"]
cost_class = "native"           # native | interpreter | jvm
side_effects = []               # 已知危险，例如 "first run downloads runtime"
status = "regex-only"           # measured-macos | regex-only | untested
source = "doc: samtools(1)"
sample = """samtools 1.17\nUsing htslib 1.17\n"""   # 文档中的输出样例，不是本机捕获的
```

版本要保存原始串（`0.7.17-r1188`）和规范化后的串（`0.7.17`）。和锁比较时，默认用规范化串；锁可以设为严格模式，比较原始串加 build。conda 的 build 字符串单独保存。

**条目一共 41 个**（`rules_eval.py` 的结果在 `results/rules_eval.json`）：

- **measured-macos，16 个**：在本机执行，并和元数据交叉核对。
  - r（Rscript/R）、python（python3/python3.12）、java、perl、go、ssh、awk、git、curl、bzip2、uv、sqlite3、node、clang（clang/gcc/cc）、openssl：版本全部解析正确。
  - 能从路径得到元数据的，结果和元数据一致：Rscript 4.6.2、python3.12 3.12.15（Cellar 是 3.12.15_1）、java 21.0.12.1、go 1.27.4、uv 0.13.7、node 26.14.0、openssl 4.1.1。
  - mamba/micromamba：被正确判为失败（exit -6），没有从报错里误取版本。
  - 每次探测的耗时（热，不含 Seatbelt）：1.7 ms（awk）到 54 ms（node）；java 18 ms。
- **measured-linux，1 个**：minimap2，在远端 CentOS 8 主机上的真实输出 `2.24-r1122` 通过【实测-远端】。同一次测量也在 Linux 上复核了 r（4.2.0）、python（3.6.8）、java（1.8.0_302 → 8.0.302）三个 measured-macos 条目，但没有核对输出流。
- **regex-only，21 个**：本机没装，正则只和文档中的样例对过，全部解析出了预期的版本和组件（例如 gatk 同时得到 HTSJDK 4.1.0 和 Picard 3.1.1）。
  - bwa、samtools、bcftools、htslib（tabix/bgzip）、bedtools、STAR、fastqc、gatk、snakemake、nextflow、salmon、hisat2、bowtie2、fastp、multiqc、seqkit、cutadapt、blast、conda、pixi、singularity/apptainer。
  - **注意**：样例输出是按上游文档和源码整理的，没有在本机捕获，实际格式可能随版本变化（例如 Rscript 旧版本输出到 stderr，STAR 2.5 的格式是 `STAR_2.5.x`）。
- **untested，3 个**：bwa-mem2、picard、trimmomatic。只有文档依据，参数形式或退出码不确定。picard 应该优先读 jar manifest。

没有安装任何生信工具。

## 6. 命令行上看不到的工具（Q5）

【实测-本机】：`exec_observe.py`，结果在 `results/exec_observe.json`。

测试脚本 `run.sh`：通过 `$W/…` 路径调用 samtools 和 bwa，通过 `T=bzip2; $T --help` 调用 bzip2，再执行 `git --version`。

| 方法 | 能看到什么 | basis |
|---|---|---|
| 只解析命令行 `bash run.sh` | 只有 bash 和脚本名，标记为 hidden | inferred |
| 解析一层脚本，替换简单的 `VAR=value` | samtools、bwa、bzip2、git，4 个都找到了；看不到 `/usr/bin/git` 背后真正执行的 Xcode git | inferred |
| Seatbelt 报告 `process-exec*` | bash、samtools、bwa、`/bin/sh`（解释器）、bzip2、`/usr/bin/git`，以及**它实际 exec 的** `/Applications/Xcode.app/…/git` | observed |

Seatbelt 版本耗时 50 ms，直接运行 24 ms。`log stream` 在这个账号下可以直接读取。

**工作流引擎**【文档】：

- **snakemake**：可以记录 declared。
  - `.snakemake/metadata/` 里按输出文件记录了每个 job 的 shell 命令、conda 环境哈希和容器镜像；
  - 规则里的 `conda:` 文件和 `container:` 也能提供环境信息；
  - shell 命令可以再解析一层，得到 inferred。
- **nextflow**：
  - nf-core 的惯例是每个 process 输出 `versions.yml`，最后汇总成 `software_versions.yml`，可以记为 declared；
  - 每个任务的 `.command.sh` 可以解析一层，得到 inferred；
  - trace 文件只有进程信息，没有版本。
- **集群执行器**：任务在计算节点上运行，外层的观测器够不着。要么在作业脚本里插入包装器和闸门，要么只能接受 declared。

**exec 观测是不是 `step_tools` 更好的来源？**

- 运行后，是的：它给出的是真正执行过的文件（observed）。规避了变量、函数、shim 和 CPU 分派带来的偏差，还能补上 one-level 解析漏掉的东西。
- 但它只给路径，版本仍然要走第 3 节的流程。它是事后才有的，所以运行前的闸门仍然只能依赖 inferred 加缓存。
- Linux 上，原型 B 推荐的 `LD_PRELOAD` 拦截器可以同时 hook `execve`，事件数远少于文件读取。但它漏掉静态链接和 Go 程序直接发起的 exec，例如 seqkit 子进程【文档】。`strace -f -e trace=execve` 完整，但要求允许 ptrace【文档】。
- 另一条路是 PATH shim 目录：为锁定的工具名放一层包装，在 exec 时记录并检查版本，能跟着作业环境走到计算节点上。但它会被 `conda activate` 等把 PATH 重新排在前面的操作绕过，也看不到绝对路径调用【推断】。

## 7. `tool_versions` 和 `step_tools` 要存什么

```
tools(id, name, category, rule_id)
tool_versions(id, tool_id, version_raw, version_norm, build NULL, content_sha256 NULL,
              UNIQUE(tool_id, version_raw, build))
tool_file_cache(context_id, node_class, invoked_path, real_path, ino, size, mtime_ns, ctime_ns,
                extra_key NULL,               -- 被包装目标 / shim 配置哈希
                tool_version_id NULL, status, -- known | unknown | broken | timeout | unsafe
                version_method,               -- probe | conda-meta | dist-info | r-description | brew-path
                                              -- | dpkg | rpm | path-pattern | image-label | jar-manifest
                                              -- | script-var | hash-lookup | user
                confidence, observed_at, probe_excerpt NULL)
hash_versions(content_sha256, tool_version_id)          -- 跨上下文共享
env_snapshots(id, context_id, prefix, kind, fingerprint, packages_json, taken_at)
step_tools(step_id, tool_id, tool_version_id NULL,
           invoked_name, resolved_path, node_class,
           source_kind,   -- conda | pixi | venv | container | module | brew | system | user-path | shim
           source_ref,    -- 环境前缀 + env 指纹 | 镜像 digest | 模块名/版本 | 系统包名
           basis,         -- observed | declared | inferred：这个 Step 是否真的调用了它
           version_method, version_status, lock_status)  -- match | mismatch | unlocked | unknown
```

- basis 和 version_method 是**两个独立的维度**。例如“exec 观测到调用了 gatk（observed），版本来自 jar manifest（元数据）”。不能合并成一个字段。
- 环境指纹（设计第 4 步“环境哈希变了才采集包列表”）的代价【实测-本机】：
  - conda-meta 文件名（`name-version-build.json`）的 sha256：300 个包用 0.13 ms，是模拟环境；
  - `conda-meta/history` 的 stat：3 µs，每次 conda 事务都会追加这个文件【文档】；
  - Python dist-info 目录名扫描：0.1 ms（本机只有 8 个包）；
  - R 的 DESCRIPTION 直接读取：30 个包 5.6 ms，`installed.packages()` 是 108 ms；
  - pixi 用 `pixi.lock` 的哈希【文档】。
- 在模拟的 300 包环境里查一个文件属于哪个包：JSON 全量扫描 9.4 ms，`grep -l` 19 ms。所以只在未命中时做，结果按环境指纹缓存。

## 8. 2.0 发布时仍然只能是“版本未知”的情况

- 命令本身是变量、`eval`、shell 函数或别名（交互 shell 里的 `conda` 就是函数）、超过一层的 source，或者 Python/R 脚本里用计算出来的名字调用的子进程。exec 观测能补上“用了什么”，版本仍然要另外确定。
- 项目目录内的自编译程序和脚本：按规则不执行。没有元数据时，只能记录哈希和 `unsafe-to-execute`。
- 既没有版本参数也没有包元数据的工具：BSD 的 sed、find，只能记操作系统版本；内部开发的二进制。
- 已损坏的工具，记为 `broken`。
- 没有 label、而且策略不允许在里面探测的容器镜像（探测要启动一次容器，代价 0.2–2 s【文档】）。
- 没有 manifest、探测又超出预算的 JVM 工具。
- 集群执行器下工作流引擎内部的工具：只有 declared（versions.yml、snakemake metadata），除非在作业脚本里加了包装器。
- 运行前无法复现 Step 环境的 shim（cwd 或环境变量在运行时才确定）。
- Linux 上只用 `LD_PRELOAD` 时，静态链接和 Go 程序 exec 的子进程（basis 退化为 inferred）。
- 本地 Windows 上下文：本原型完全没有覆盖。

## 9. 开放风险，以及还缺的测量

1. **只有一台 Linux 远端主机的实测数据，而且它不是集群**（第 2.2b 节）。工具不在共享文件系统上，没有模块系统，生信工具只有 minimap2。所以“共享文件系统上工具的 mtime 和 size 是否会过期”这个核心开放问题，**仍然没有实测**。NFS 属性缓存、Lustre、GPFS、CVMFS、时钟偏差和节点间差异的结论仍然来自文档。RTT 也没有直接测，只有复用通道 21 ms 这个上界。
2. **远端 shell 的可移植性**：在 CentOS 8 上，GNU `stat -c '%.9Y'` 返回了纳秒精度，`readlink -f` 可用，`timeout -s KILL` 可用【实测-远端】。但 `resolver.py` 里的完整 sh 库（FIFO、`set -m`、融合闸门）**只在 macOS 的 bash（以 sh 模式运行）上跑过**，在远端没有运行。待验证：dash、busybox；`stat -c '%.9Y'` 要求较新的 coreutils，旧版本会退回到秒精度；`readlink -f` 是否可用；`mktemp -d`；`set -m` 能不能为后台任务建立进程组。
3. **共享主连接是串行的**：慢探测会阻塞同一上下文的其他 RPC。闸门的预算必须远小于 RPC 超时，否则超时会导致主连接被重建。
4. **setup 前缀**（`module load`、`conda activate`）要在解析之前执行，`module load` 本身可能要 0.2–2 s【文档】，也可能有副作用。可以按 `LOADEDMODULES` 和 `MODULEPATH` 的指纹缓存结果。
5. **融合闸门会改变 Run 的启动路径**：nohup、sbatch 的包装都要改，而 `sbatch` 情况下闸门必须在计算节点上执行。
6. **ctime 引起的多余未命中**：共享的 conda 包缓存每链接一个新环境，同一 inode 的 ctime 就会变，于是要复核哈希。大二进制在 NFS 上做哈希可能要数秒。
7. **规则表需要维护**：输出格式会随版本变化，21 个 regex-only 条目的样例都需要在真实安装上补测；输出流（stdout 还是 stderr）在远端也还没有核对。
8. **探测仍然是在远端执行不可信代码**：Linux 上没有无特权的禁网手段（用户命名空间被禁用时），一个名不副实的工具在规则之内仍然可能做任何事。
9. exec 观测依赖已标为 DEPRECATED 的 `sandbox-exec` 和 `log stream`，与原型 B 的风险相同。

**已经做过的远端测量**：`remote/remote_bench.sh` 和 `remote/client_rtt.sh` 已在用户批准的一台主机上运行，结果见第 2.2b 节和 `results/remote_linux.json`。

**仍然值得补测的**，每一项都需要另行批准：

- 一台**集群登录节点**，工具装在 NFS、Lustre 或 GPFS 上，并且有模块系统。用同一套脚本，再加两项：
  - 在另一个节点上替换文件后，立刻在本节点上 `stat`，看属性能过期多久；
  - 在计算节点上做一次解析，看同一路径在不同节点上是否对应不同的文件。
- 在远端运行 `resolver.py` 的融合闸门，验证 dash 下的可移植性和远端执行时间。
- 在**登录 shell**（`sh -lc`）里重复解析，看 conda 和模块初始化后能多找到哪些工具。
