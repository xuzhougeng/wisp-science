# 原型 B 报告：输入边（读文件）能达到什么 basis

分支 `claude/proto-b-input-basis-78425e`，代码和原始结果在 `scratch/proto-b/`（未推送）。没有运行仓库自带的任何测试套件。

**标注约定**：
- 【实测】：在本机（Apple M6，macOS 27.0，SIP 开启，当前用户属于 admin 组）跑出来的结果。
- 【源码】：读库或本仓库源码得出，没有运行。
- 【文档】：来自官方文档或公开资料，本机无法验证（Linux、Windows、SSH、WSL 全部属于这一类）。
- 【估计】：我的推断，没有数据支撑。

---

## 1. 结论（先看这里）

1. **macOS 上找到了一个不需要 sudo、整棵进程树都覆盖的读观测器：Seatbelt 报告模式。** 【实测】
   - 做法：用 `sandbox-exec -f profile.sb` 包住 Step 或 kernel 进程。profile 放行一切，但对项目根下的读加上 `(with report)`。内核把每次读写进统一日志，`log stream --predicate 'sender == "Sandbox"'` 能读到。
   - 覆盖面：所有测试负载召回率都是 100%，包括 SIP 保护的 `/bin/cat`、`wc`，经 `sh -c` 再到 `xargs` 的孙进程，C 库里的 `open`/`fopen`，`mmap`，以及 h5py、pysam、pyarrow、polars。
   - 单进程 50,000 个不同文件全部收到。
   - 持久 kernel 跑 30 个 cell，按 cell 归属全部正确，每个 cell 结束后 host 等报告到位的中位时间是 7.5 ms。
   - 风险：`sandbox-exec` 在 man page 里标为 DEPRECATED；非 admin 用户能否运行 `log stream` 没有验证。
2. **Python 审计钩子（`sys.addaudithook` 上的 `open` 事件）是所有平台都能用的主力，但单独用不够。** 【实测】
   - 漏掉的读取方：pandas 3 的 `read_parquet`、全部直接调用的 pyarrow 读取函数、polars、h5py/anndata、pysam、ctypes 调用的 C 库，以及子进程。
   - 补法：在库的 Python 入口处包一层，记录路径参数，叫“入口包装”。测试里，钩子漏掉的进程内读取（ctypes 直接调 C 库的那两例除外）全部被补上。
   - 开销：只记录不解析路径，每次 open 增加不到 1.5 µs；在钩子里做 `realpath` 加 `stat`，每个不同路径增加约 12 µs。所以路径解析要挪到 cell 结束后做。
3. **`DYLD_INSERT_LIBRARIES` 拦截 `open` 不适合 shell Step。** 【实测】
   - 原因：Wisp 的 shell 工具在 Unix 上用 `sh -c`（`crates/wisp-tools/src/shell.rs:127`）。`/bin/sh` 受 SIP 保护，dyld 会把 `DYLD_*` 变量从它的环境里清掉，之后所有子孙进程都拿不到拦截器。
   - 本身也不覆盖 `/usr/bin` 里的工具，以及开了 hardened runtime 的二进制。
   - 只适合在 kernel 进程内部作为 Seatbelt 的备选。
4. **以下手段在 macOS 上无特权时不可用，或者太弱，只能当辅助信号。** 【实测】
   - `fs_usage` 要求 root。
   - `dtrace` 报 “requires additional privileges”。
   - FSEvents 对纯读取不产生任何事件。
   - atime 的行为类似 relatime：修改后第一次读会更新，之后再读不再更新。
   - libproc 采样打开的 fd：持有不到一个采样间隔的读全部漏掉。
5. **P1 建议的优先级。**
   - (1) Python kernel：审计钩子收集读取，加上入口包装。全平台通用。
   - (2) agent 声明 `reads`/`writes` 的运行前校验和运行后交叉核对。全平台通用。
   - (3) macOS：shell Step 和 kernel 都走 Seatbelt 报告模式。
   - (4) Linux、WSL、SSH 远端：用 `LD_PRELOAD` 拦截器，`strace -f` 作可选回退。这一项必须先在 Linux 上补测。
   - (5) snakemake/nextflow 适配器：把工作流自己声明的输入输出作为 Run 规格。
   - (6) R：追踪连接构造函数，加上入口追踪。
   - 2.0 发布时仍然只能是 inferred 的：Windows 上的 shell 和外部程序，Linux 上的 Go 或静态链接工具，没有包装器的集群作业，以及网络 URL 输入。

---

## 2. 矩阵：每类 Step × 每个平台能达到的最好 basis（假设 P1 按第 5 节建好）

basis 取值说明：
- **observed**：运行时实际看到了读取。
- **observed(API)**：看到了带这个路径的库调用，“读了”这一点依据 API 语义推定。
- **declared-verified**：agent 声明的读取，经过存在性检查和哈希核验。
- **declared(Run)**：Run 规格或工作流引擎声明的输入。
- **inferred**：从源码里的路径词元推断。

| Step 类型 | macOS 本地 | Windows 本地 | Linux 本地 | SSH 远端 Linux（含集群共享 FS） | WSL（由 Windows 驱动） |
|---|---|---|---|---|---|
| **Python kernel cell** | **observed**：审计钩子【实测】+ 入口包装【实测】+ kernel 在 Seatbelt 下运行【实测】，覆盖 C 库和子进程。前提：`sandbox-exec` 存在、`log stream` 可读。 | **observed**：审计钩子覆盖 Python 层的 open【文档：审计钩子跨平台】；**observed(API)**：入口包装列表内的 C 读取。其余 C 库和子进程只能 **declared-verified / inferred**。 | **observed**：审计钩子 + 入口包装 + kernel 带 `LD_PRELOAD` 拦截器【文档；未实测】。拦截器漏 Go、静态链接、setuid 程序。 | 同 Linux。审计钩子和入口包装是纯 Python，随 kernel_worker 一起走，不受共享 FS 影响【源码】。拦截器 `.so` 需要随上下文上传，并按 glibc 和架构构建【文档】。 | 同 Linux，在发行版内部执行【文档】。`/mnt/c` 上的文件照样能被 Linux 侧观测【文档】。 |
| **R kernel cell** | **observed**：`trace()` 连接构造函数覆盖 base R 全部读取方【实测】；**observed(API)**：fread、readr/vroom 的入口追踪【实测】；子进程和 `file.copy` 由 Seatbelt 兜底【实测】。arrow、hdf5r 没装上，未测（见第 3.2 节）。 | 连接追踪 + 入口追踪【实测于 macOS；R 层机制与平台无关】。C 层读取和子进程只能 **declared / inferred**。 | 连接追踪 + 入口追踪 + `LD_PRELOAD`【入口部分实测于 macOS；`LD_PRELOAD` 为文档】。 | 同 Linux【同上】。 | 同 Linux【同上】。 |
| **shell：直接命令** | **observed**：Seatbelt 报告模式【实测，SIP 二进制和孙进程都覆盖】。DYLD 拦截器不可用【实测】。 | **declared-verified + inferred**。无特权的进程树观测手段不存在：ETW 文件 I/O 需要管理员【文档】。Detours 注入可作为 P2 研究项。 | **observed**：`LD_PRELOAD`（不需要特权，漏静态链接、Go、setuid）或 `strace -f`（完整，但要求 ptrace 允许且已安装）【文档】。 | **observed**：前提同 Linux，另外要求远端可写临时目录放拦截器、`ptrace_scope` 不超过 1。否则退回 **declared-verified + inferred**【文档】。 | **observed**：同 Linux【文档】。 |
| **shell：脚本（`bash run.sh`）** | 同上，**observed**（进程树级别，脚本内部的调用全部覆盖）【实测：`sh`→`xargs`→`wc` 链】。 | **declared-verified + inferred**。推断时要扫描脚本文件本身，而不只是命令行【源码：1.x 只扫命令行】。 | 同直接命令【文档】。 | 同直接命令【文档】。 | 同直接命令【文档】。 |
| **shell：工作流引擎（snakemake/nextflow）** | **declared(Run)**：引擎的规则输入（snakemake 的 `input:`，nextflow 暂存到工作目录的输入），运行前哈希核验【文档】。本地执行器下再叠加 Seatbelt **observed**【由第一行实测外推】。 | **declared(Run)**【文档】。 | **declared(Run)** + 本地执行器下 `LD_PRELOAD`/strace **observed**【文档】。 | **declared(Run)**。集群执行器把任务提交到计算节点，外层包装器够不着，作业脚本里没有包装器的部分只有 declared【文档】。 | **declared(Run)** + Linux 机制【文档】。 |
| **长时作业（Run/Job）** | **declared(Run)** + 作业进程在 Seatbelt 下运行，日志事后收割【实测机制；收割流程未实测】。 | **declared(Run)**，其余 inferred【文档】。 | **declared(Run)** + 作业包装器（`LD_PRELOAD` 或 `strace -f -o`）事后收割【文档】。 | **declared(Run)** + 作业脚本内的包装器。共享 FS 上的 inotify 和 atime 不可靠（见第 4 节）【文档】。 | **declared(Run)** + Linux 机制【文档】。 |

**到 2.0 仍是 inferred 的格子**：
- Windows 上的 shell、脚本和外部程序（没有声明时）；
- Linux 上 Go 编写或静态链接的工具（例如 Go 写的 seqkit）在只有 `LD_PRELOAD` 时；
- 集群计算节点上没装包装器的作业；
- 通过 URL 或 `s3://` 读取的输入；
- Wisp 进程树之外的程序（GUI 工具、用户自己开的终端）发生的读。

---

## 3. 解释器内读取方覆盖（实测）

### 3.1 Python：审计钩子逐库覆盖

脚本：`py/readers_coverage.py`。每个用例在一个新的子解释器里运行。四种机制同时测，结果文件是 `results/coverage_venv_macos.json` 和 `results/coverage_py312_macos.json`。

测试环境：
- Python 3.12.15（Homebrew）；
- pandas 3.1.2、pyarrow 26.0.1、h5py 3.16.0（HDF5 2.0.0）、anndata 0.13.5、pysam 0.24.1、polars 2.2.0、numpy 2.5.5；
- PIL 13.0.0 在 Homebrew Python 下测试。

表头说明：
- **审计 open**：审计钩子收到了 `open` 事件。
- **入口包装**：`py/entry_shims.py` 的包装记录到了路径。
- **DYLD 拦截器**：`macos/openlog.c` 记录到了。
- **Seatbelt**：沙箱报告里出现了这个文件，括号里是报告中的进程名。

| 读取方式 | 审计 open | 其他审计事件 | 入口包装 | DYLD 拦截器 | Seatbelt |
|---|---|---|---|---|---|
| builtin `open`、`pathlib`、`os.open`、`io.FileIO`、csv、json、gzip、pickle、`mmap` | Y | — | n/a | Y | Y |
| `shutil.copyfile`（读端） | Y | `shutil.copyfile` | n/a | Y | Y |
| `import` 项目模块、`runpy` | Y | `compile` | n/a | Y | Y |
| `sqlite3.connect`（含 URI 只读模式） | **—** | `sqlite3.connect`（带库路径） | n/a | Y | Y |
| numpy：`load`（.npy、.npz、`mmap_mode`）、`memmap`、`fromfile`、`loadtxt`、`genfromtxt` | Y | — | n/a | Y | Y |
| `PIL.Image.open` | Y | — | n/a | Y | （venv 里没有 PIL，未测） |
| pandas `read_csv`（c、python、pyarrow 三种引擎，以及 .gz） | Y | — | n/a | Y | Y |
| pandas `read_feather` | Y | — | n/a | Y | Y |
| **pandas `read_parquet`**（字符串路径或 `Path`） | **—** | — | Y（经 `pyarrow.parquet`） | Y | Y |
| **pyarrow** `parquet.read_table`、`csv.read_csv`、`dataset` | **—** | — | Y | Y | Y |
| **polars** `read_csv`、`scan_csv().collect()`、`read_parquet` | **—** | — | Y | Y | Y |
| **h5py** `File`、**anndata** `read_h5ad`（含 `backed='r'`） | **—** | — | Y（包装 `h5py.File`） | Y | Y |
| **pysam** `AlignmentFile`、`FastaFile` | **—** | — | Y | Y | Y |
| **ctypes 调用 libc** `open`/`fopen`（代表任意 C 库） | **—** | — | — | Y | Y |
| `subprocess.run(['cat', P])`、`shell=True`、`os.system` | **—** | `subprocess.Popen`/`os.system`（只有 argv） | — | **—**（子进程是 SIP 二进制） | **Y（报告进程名为 cat、wc）** |
| 子进程是非 SIP 的 Python | **—** | `subprocess.Popen` | — | Y | Y |

**绕过审计钩子的读取方，及能补上它们的第二种机制**：
- **pandas `read_parquet`、pyarrow、polars、h5py、anndata、pysam**：在 C、C++ 或 Rust 里打开文件，审计钩子看不到【实测】。
  - 入口包装能补上主文件【实测】，但看不到 htslib 隐式读取的索引文件（.bai、.fai、.tbi、.csi）【源码】。
  - 入口包装也看不到 pyarrow dataset 或 polars glob 展开后的成员文件【源码；本实验的 dataset 用例只有单个文件】。
  - Seatbelt（macOS）或 `LD_PRELOAD`（Linux）能补全这些。
- **sqlite3**：不走 `open` 事件，但单独的 `sqlite3.connect` 审计事件带库路径【实测】，在钩子里多处理一个事件就够了。
- **任意 C 扩展直接调用 libc**：只有 OS 层机制能看到【实测】。
- **子进程**：审计钩子只拿到 argv【实测】。macOS 上 Seatbelt 能看到并带上子进程的 pid 和进程名【实测】。DYLD 拦截器看不到 SIP 子进程【实测】。
- **scanpy 未安装（不在批准清单内）**：它的读取函数落到 anndata、h5py、pandas、scipy 上【源码】，覆盖情况应与这些库相同。

入口包装要注意的两个实现细节，都已实测：
- 库在 cell 内部才 import 时，必须在 import 之后再装包装。所以要挂在 kernel_worker 已有的 `builtins.__import__` 包装上；第一版漏了这一步，pyarrow 的包装就没有生效。
- pysam 这类 Cython 扩展类型的构造在 `__cinit__` 里完成，子类包装不能再把参数传给 `object.__init__`。

### 3.2 R：连接追踪和入口追踪（实测）

脚本：`r/trace_reads.R` 和驱动 `r/run_r_coverage.py`，结果在 `results/coverage_r_macos.json`。

测试环境：
- R 4.6.2（Homebrew，由用户安装）；
- data.table 1.18.6.1、readr 2.2.0、vroom 1.7.1、Matrix 1.7.6，装在临时库里。

机制说明：
- **连接追踪**：对 base 命名空间里的 `file`/`gzfile`/`bzfile`/`xzfile`/`url` 做 `trace()`。
- **入口追踪**：对 `data.table::fread`、`readr::read_*`、`vroom::vroom` 做 `trace()`，从被追踪函数自己的帧里取路径参数。
- **DYLD**：直接启动 `bin/exec/R`。原因见下文第三条。
- **Seatbelt**：用哨兵文件按用例切分报告。

| 读取方式 | 连接追踪 | 入口追踪 | DYLD 拦截器 | Seatbelt |
|---|---|---|---|---|
| `read.csv`（含 .gz）、`read.table`、`readLines`、`scan`、`readBin`、`readChar` | Y | n/a | Y | Y |
| `readRDS`、`load`、`source`、`sys.source` | Y | n/a | Y | Y |
| `Matrix::readMM` | Y | n/a | Y | Y |
| `file.copy`（读端，在 C 里复制） | **—** | n/a | Y | Y |
| `data.table::fread`（位置参数和 `file=` 两种写法） | Y（见下） | Y | Y | Y |
| `readr::read_csv`（含 .gz）、`read_lines` | Y（见下） | Y | Y | Y |
| `system('cat …')` | **—** | — | **—**（经 `/bin/sh`） | **Y（进程名 cat）** |
| `system2` 启动子 Rscript | **—** | — | **—** | Y |
| arrow 的 `read_parquet`/`read_feather`/`read_csv_arrow`/`open_dataset`，hdf5r 的 `H5File` | 未测 | 未测 | 未测 | 未测 |

要点：
- **base R 的读取全部经过连接构造函数**，包括 `readRDS`、`load`、`source`。trace 改的是 base 命名空间里的绑定，所以 base 函数之间的内部调用也能看到【实测】。
- **fread 和 readr 被连接追踪看到，是因为它们检测压缩格式时用 `readBin(path)` 读了文件开头的几个字节。真正解析文件的读取在 C/C++ 里（fread 用 mmap，vroom 用 mio）**【实测调用栈，见 `results/r_conn_trace_explained.txt`】。这个信号依赖库的实现细节，不能当作机制依赖，入口追踪才是有意的手段。
- **DYLD 拦截器对 R 默认无效**：`Rscript` 会 exec `bin/R`，而 `bin/R` 是 `#!/bin/sh` 脚本，SIP 的 `/bin/sh` 会清掉 `DYLD_*`【实测】。改为直接启动 `bin/exec/R` 并设好 `R_HOME` 后就能生效【实测】。如果 P1 要在 R kernel 上用 DYLD 拦截器，启动器必须这样做；用 Seatbelt 则没有这个限制。
- **arrow、hdf5r 没装上，仍未实测**：
  - arrow：darwin-arm64 拿不到预编译的 libarrow；源码构建需要下载第三方依赖，AWS SDK 下载遇到 GitHub 的 HTTP 503，cmake 下载也失败；重试时 cloud.r-project.org 不可达。
  - hdf5r：需要系统的 HDF5 库（`brew install hdf5`），不在批准清单里。
  - 预期结果【源码】：两者都在 C++/C 里打开文件，连接追踪看不到；入口追踪能拿到主路径；Seatbelt 能看到全部，与 Python 的 pyarrow、h5py 一致。
  - Seurat 的 `Read10X` 读取走 `Matrix::readMM` 和 base 的 `read.delim`，连接追踪能覆盖；`Read10X_h5` 走 hdf5r【源码】。

---

## 4. 开销（实测）

### 4.1 审计钩子

脚本：`py/hook_overhead.py`。测法：每个 cell 打开并读取 N 个 100 B 的小文件，重复 5 次取最好值。不装钩子时，每次 open+read 的基线约 10–15 µs。

| 钩子变体 | 每次 open 的额外开销 |
|---|---|
| 1.x 现状：只看写意图（`write_only`） | 0.15–1.5 µs |
| 只追加记录 (path, mode, flags, t_ns)（`read_list`） | 0.03–1.3 µs |
| 钩子内做 `abspath`+`realpath`+根目录判断（`read_resolve`） | **11–13 µs**（每次 open 的成本约翻倍） |
| 再加 `os.stat`（`read_stat`） | 11–14 µs |
| 先按原始路径去重，再 resolve 和 stat（`read_fast`） | 同一组文件反复读时 1.1–2.7 µs；全是不同文件时 14–20 µs |

结论：
- 钩子里只做追加记录。
- 去重、`realpath`、`stat` 放到 cell 结束时批量做，每个不同路径约 12 µs。
- 一个读 100 个文件的典型 cell 额外不到 2 ms；10,000 个不同文件约 0.13 s【实测数字外推】。
- 结果文件：`results/hook_overhead_py312_macos*.json`。

### 4.2 其他机制

**DYLD 拦截器**：每次 open 增加 0.7–2 µs，其中包括写一行日志【实测】。

**Seatbelt 报告模式**（`results/sandbox_report_macos.json`）【实测】：
- 每个 Step 固定增加约 8–10 ms（`cat` 读 200 个文件：6.4 → 15.4 ms）。
- 每次被报告的读约 6.5 µs（Python 读 2000 个文件：39.9 → 52.9 ms）。
- 只做 stat 的负载变慢最明显（100 次 stat：14 → 48 ms），原因是 profile 用的是 `file-read*`，连元数据读取也报告了。P1 只对 `file-read-data` 开报告就能避开这部分【文档/推断，未实测】。
- mmap 用例出现过一次 17 → 192 ms，没有复测，原因不明。

**sha256 吞吐**：约 2.7 GiB/s，单线程，测试时文件在页缓存里【实测，`results/hash_throughput_macos.json`】。32 MiB 约 12 ms，1 GiB 约 0.37 s。冷盘和网络 FS 会慢得多【文档】。

---

## 5. 各 OS 级机制：能不能用、漏什么、代价多少、要什么权限

### macOS（实测）

结果见 `results/macos_probes.txt` 和 `results/sandbox_*`。

- **Seatbelt 报告模式**（`sandbox-exec` + `(allow file-read* (subpath ROOT) (with report))` + `log stream`）：
  - 是否可用：可用，不需要 sudo，不需要 entitlement。
  - 覆盖面：内核强制，SIP 二进制、C 库、孙进程都逃不掉。
  - 召回率：2,000、20,000、50,000 个不同文件都是 100%。
  - 去重行为：
    - 同一文件在同一突发里连读 500 次，只报告 2 次；
    - 每隔 0.3 s 一组的突发，每组至少报告 1 次；
    - 间隔 2 s、10 s、58 s 的重复读，每次都报告。
  - 归属：报告里带 pid 和进程名，能区分 kernel 自己的读和子进程的读。
  - 按 cell 切分：用每个 cell 唯一的哨兵文件分隔报告流，30/30 个 cell 归属正确，不依赖时钟对齐。
  - 漏掉的：
    - 只报告 profile 里列出的根目录下的读，外部根目录要显式加进 profile；
    - `sandbox-exec` 已标为 DEPRECATED【实测 man page】，将来 macOS 可能移除【推断】；
    - 已经在沙箱里的父进程（比如 App Store 沙箱版本）不能再套【文档】；
    - 非 admin 用户能否运行 `log stream`：未验证；
    - 网络文件系统（SMB、NFS 挂载）：未测。
  - 坑：`sandbox-exec` 自己是 SIP 二进制，会清掉 `DYLD_*`，不能和 DYLD 拦截器叠加【实测】。
- **DYLD_INSERT_LIBRARIES 拦截器**（拦截 `open`、`openat`、`fopen`、`open$NOCANCEL`）：
  - 不需要特权。
  - 能看到的：Homebrew/conda/uv 安装的二进制和 Xcode 的 python3。
  - 看不到的：
    - `/usr/bin/python3`、`/bin/cat` 等 SIP 二进制；
    - 经过 `/bin/sh` 再启动的孙进程，因为 sh 的环境里 `DYLD_INSERT_LIBRARIES` 已被清空；
    - hardened runtime 二进制（同时有 `allow-dyld-environment-variables` 和 `disable-library-validation` 两个 entitlement 时才生效，只有前者不行）。
- **`fs_usage`**：输出 “must be run as root”。**`dtrace`**：输出 “DTrace requires additional privileges”，而且 SIP 开着。两者都不可用。
- **Endpoint Security**：需要 Apple 审批的 `com.apple.developer.endpoint-security.client` entitlement、root 和完全磁盘访问权限【文档】。不可用。
- **FSEvents**（逐文件模式）：两次纯读取都没有事件，写入有事件。不能观测读取。
- **atime**：APFS Data 卷没有 `noatime` 挂载选项。表现为：修改后第一次读会更新 atime，再读不更新，再次修改后读又更新。等价于 relatime，只能回答“上次修改后有没有被读过”，迭代分析里同一个文件第二个 Step 读它就没有信号了。
- **libproc fd 采样**（`proc_pidinfo`；同一用户的进程不需要特权；每次采样 4–30 µs）：

  | 文件保持打开的时长 | 采样间隔 1 ms | 采样间隔 10 ms | 采样间隔 100 ms |
  |---|---|---|---|
  | 0 ms | 0% | 0% | 0% |
  | 1 ms | 72% | 8% | 1% |
  | 10 ms | 100% | 96% | 10% |
  | 100 ms | — | 100% | 100% |

  只对长时间打开的大文件（BAM、HDF5）有用，可以当作弱证据，用来核对 agent 的声明。

### Linux（全部【文档】，未实测）

- **`strace -f -e trace=openat,openat2,open -y`**：
  - 进程树级别、按系统调用观测，覆盖 Go 和静态链接程序。
  - 要求 ptrace：Yama 的 `ptrace_scope` 为 0 或 1 时，由 strace 启动的子进程可以被追踪；为 2 时需要 `CAP_SYS_PTRACE`；为 3 时完全禁用。
  - 代价：系统调用密集的负载会慢几倍，计算密集的负载影响小；`--seccomp-bpf`（strace 5.3+）能大幅降低开销。
  - 集群上：登录节点常有 strace，计算节点不一定装。旧内核上的 Docker 默认 seccomp 配置会拦 ptrace。
- **`LD_PRELOAD` 拦截器**：
  - 不需要特权。
  - 需要拦截 `open`/`open64`/`openat`/`openat64`/`__open_2`/`fopen`/`fopen64`/`creat` 等一整组函数。
  - 漏掉：静态链接的程序；Go 程序（Linux 上默认直接发系统调用）；setuid 程序；io_uring 的 openat；直接用 `syscall()` 打开文件的代码。
  - 优点：能跨过 `sh`。Linux 没有 SIP 那种清环境的机制，这是它和 macOS DYLD 的关键区别。
- **inotify**（`IN_OPEN`/`IN_ACCESS`）：
  - 不需要特权，但没有 pid，只有 Step 串行执行时才能归属。
  - 每个目录要单独加 watch。
  - 网络 FS（NFS、Lustre、GPFS）上只看得到本节点的访问，看不到其他计算节点。
  - 事件队列有上限（`max_queued_events`），会溢出。
- **fanotify**：带 pid，传统上需要 `CAP_SYS_ADMIN`。5.13 以后有受限的无特权模式（只支持 inode mark，需要 FID 上报），是否够用需要实测。
- **eBPF**：需要 `CAP_BPF`+`CAP_PERFMON` 或 root，多数发行版默认禁止无特权 BPF。集群上基本不可用。
- **seccomp user notification**：不需要特权，可以作为研究方向，复杂度高。
- **`/proc/<pid>/fd` 采样**：特性和上面测的 macOS libproc 采样相同。
- **atime**：默认 `relatime`，行为和本机测的 APFS 一样；Lustre、GPFS 上常见 `noatime`。

### Windows（全部【文档】，未实测）

- **ETW**：NT Kernel Logger 和 Microsoft-Windows-Kernel-File 需要管理员权限（部分 provider 允许 Performance Log Users 组）。
- **Process Monitor、minifilter 驱动**：需要管理员。
- **Detours/API Hook**（往同一用户的进程注入 DLL，拦截 `CreateFileW`，用 `DetourCreateProcessWithDlls` 传递给子进程）：不需要管理员，但会被杀毒软件拦截，也有维护成本。建议作为 P2 研究项。
- **Last Access 时间**：NTFS 默认关闭或由“系统管理”（`fsutil behavior query disablelastaccess`），精度约 1 小时。不可靠。
- **ReadDirectoryChangesW**：不报告读取，只能间接依赖 Last Access。
- **句柄枚举采样**：和 fd 采样一样，只能抓长时间打开的文件。
- **结论**：Windows 上只有进程内机制（Python 审计钩子、入口包装、R 追踪）属于 observed；shell 和外部程序只能 declared-verified 或 inferred。

### SSH 远端、WSL（全部【文档】）

- **SSH 远端**：Linux 机制都适用，但 Wisp 不能假设远端装了 strace。拦截器 `.so` 要按 x86_64/aarch64 和较老的 glibc（manylinux2014 一类）构建，再上传到上下文的临时目录。
- **集群共享 FS**：inotify 看不到其他节点，atime 常被关闭。所以只能用进程级拦截，并且包装器必须写进作业脚本里随作业一起运行。
- **WSL2**：发行版内部就是 Linux，strace 和 `LD_PRELOAD` 都可用。`/mnt/c`（9p/drvfs）上的文件被 Linux 进程读时同样能观测到。Windows 侧进程读 `\\wsl$` 下的文件观测不到。

---

## 6. agent 声明的读取（`reads` 参数）怎么核验

**运行前**（Step 开始之前，作为同步检查）：
1. 把路径规范化（`realpath`），解析成项目相对路径，或“外部根目录别名 + 相对路径”。
2. 检查文件存在，并且是普通文件或目录（目录要展开成成员）。不存在的路径直接拒绝，不入库，把错误返回给 agent。
3. 记录 stat 身份 `(dev, ino, size, mtime_ns)`。
4. 32 MiB 以下当场算 sha256（约 12 ms）。更大的文件先用 stat 身份占位，后台计算哈希，用 stat 身份缓存，下次 stat 不变就不重算。
5. Step 结束后再 stat 一次。如果变了，标记“运行中被修改”。

**运行后**（检查声明错误或遗漏）：
- **观测完整时**（macOS Seatbelt、Linux strace，或 Python 只用了已覆盖的读取方）：
  - 声明了但没观测到：降级为 `declared_unconfirmed`，UI 显示“声明但未读到”。
  - 观测到但没声明：直接作为 observed 入库。
- **只有弱观测时**（Windows shell、远端没有拦截器），对每个声明的读取依次找支持证据：
  - 源码或命令行里出现了这个路径（1.x 的路径词元规则；脚本类 Step 要扫脚本文件）；
  - atime 前进了（仅限上次修改后第一次读，见第 5 节）；
  - fd 采样看到过（仅限长时间打开的文件）。
  - 有证据：保持 `declared_verified`。一个都没有：标记“未佐证”。
- **反向检查**：源码里出现、在项目里存在，但既没被声明也没被观测到的文件，作为 inferred 补进来，提示 agent 漏了声明。

---

## 7. P1 设计建议

### 7.1 构建顺序

1. **Python kernel 读观测（全平台）。**
   - 扩展 `python/kernel_worker.py` 的 `_WriteObserver`：只读 open 只追加原始记录，加上 `sqlite3.connect` 和 `subprocess.Popen`、`os.system`、`os.posix_spawn` 事件（后者把子进程 argv 当作 inferred 线索）。
   - cell 结束时去重、realpath、stat、裁剪到根目录，和 `files_written` 一样放进结果帧上报（新字段 `files_read`）。
   - 上限和截断的处理照搬现有写入的规则，截断时设 `reads_complete=false`，和原型 A 的建议一致。
2. **入口包装（全平台）。**
   - 挂在已有的 `import_wrapper` 上。
   - 首批覆盖：h5py.File（同时覆盖 anndata、scanpy）、pysam 的五个文件类、pyarrow.parquet/csv/feather/dataset/ipc、polars 的 read_*/scan_*、netCDF4。
   - 记录的 basis 为 `observed`，mechanism 为 `api`，UI 可以显示为“经库入口观测”。
3. **agent 声明核验（全平台）。** 按第 6 节实现。
4. **macOS Seatbelt 包装。**
   - shell 工具和 kernel 启动都套上 `sandbox-exec`，profile 只对项目根和已声明的外部根开 `file-read-data` 报告。
   - 由 host 运行 `log stream` 收集报告，用每个 cell 唯一的哨兵文件切分。
   - 遇到以下情况自动降级到第 1–3 项并记录原因：`sandbox-exec` 不存在、`log stream` 失败、报告在 cell 结束 1 s 后仍未到。
   - 第 3 节的 Python 结果可以和 Seatbelt 结果取并集。
5. **Linux、WSL、SSH 远端的 `LD_PRELOAD` 拦截器。**
   - 用于 shell、kernel 和作业包装。可选回退 `strace -f`（已安装且 `ptrace_scope` ≤ 1 时）。
   - **先在 Linux 上补测**，重点看：召回率、Go 和静态链接程序的漏报、`sh -c` 能否穿过、跨 glibc 版本的可移植性。补测可以在 CI 里用假负载完成，不需要真实集群。
6. **工作流引擎适配器。**
   - 从 snakemake 的规则 I/O、`.snakemake/metadata` 和 nextflow 的 trace 与工作目录暂存输入，读出 `declared(Run)` 边，运行前做哈希核验。
7. **R。**
   - kernel_worker.R 中 `trace()` 掉 `file`/`gzfile`/`bzfile`/`xzfile`/`url`，再加入口追踪（fread、readr/vroom、arrow、hdf5r、qs、fst、readxl）。原型见 `r/trace_reads.R`，base R、fread、readr 已实测有效（第 3.2 节）。
   - 入口追踪要在包加载之后再装，和 Python 的 import 包装同理。可以用 `setHook(packageEvent(pkg, "onLoad"), …)`【文档，未实测】。
   - macOS 上用 Seatbelt 兜底 C 层读取和子进程。如果改用 DYLD 拦截器，启动器必须直接执行 `bin/exec/R`。
   - arrow 和 hdf5r 的入口追踪要在能装上它们的机器上补测。

### 7.2 观测、声明、推断的占比估计【估计，不是测量】

**典型 Python 为主的会话（macOS 本地）**

假设：
- 约 85% 的输入边来自 Python cell，15% 来自 shell。
- cell 里的读取大约是：CSV/TSV、Excel、JSON 等走 Python `open` 的占 60%，parquet/h5ad/HDF5/BAM 这类 C 读取方占 30%，子进程和其他占 10%。

估计结果：

| P1 完成到 | observed | declared-verified | inferred |
|---|---|---|---|
| 只有第 1 项 | 约 55% | — | 约 45% |
| 第 1–3 项 | 约 80% | 约 5% | 约 15% |
| 第 1–4 项（macOS） | 约 95% | 约 2% | 约 3%（URL 输入、Wisp 外部工具） |

同类会话在 Windows 上做完第 1–3 项：observed 约 80%，declared 约 5–10%，inferred 约 10–15%。

**典型 shell 为主的生信会话（SSH 远端 Linux 集群）**

假设：
- 输入大多来自 conda 安装的动态链接 C/C++ 工具（samtools、bwa、STAR、featureCounts）和 Java 工具（GATK、picard 经 JVM 调 libc）；
- Go 工具（例如 seqkit）占少量；
- 约三分之一的工作在 snakemake/nextflow 里。

估计结果：

| P1 完成到 | observed | declared | inferred |
|---|---|---|---|
| 第 1–3 项、6 项（没有远端拦截器） | 约 5% | 约 35%（工作流声明 + agent 声明） | 约 60% |
| 再加第 5 项（直接 SSH shell 和作业脚本里的拦截器） | 约 65% | 约 25% | 约 10% |

剩下的 inferred 主要是 Go/静态工具和集群执行器提交的作业。

**含义**：如果 2.0 不做第 5 项，shell 为主的远端会话里大部分 Finding 会落在“archived”等级。第 5 项是对“traceable”比例影响最大的单项，但目前完全没有在 Linux 上测过。

### 7.3 Step 记录需要保存什么

建议复用原型 A 提出的 `step_edges(step_id, dir, target_kind, target_id, basis, certainty)`，给 file 类边增加下列字段。

**每条读取边**：
- `path_key`：项目相对路径，或 `external_root_id + 相对路径`，或远端的 `context_id + 绝对路径`；
- `basis`：`observed` / `declared_run` / `declared_agent` / `inferred`；
- `mechanism`：`audit_open` / `audit_sqlite` / `api:<库名>` / `seatbelt` / `ld_preload` / `strace` / `fd_sample` / `atime` / `path_token`，可以有多个；
- `open_mode` 或 flags（只读、读写）；
- `first_seen`：Step 内的单调时间；
- `count`；
- 进程归属：`pid`、进程名、`is_kernel`；子进程记录父 pid（Seatbelt、strace 能给出）；
- stat 身份 `(dev, ino, size, mtime_ns)`：首次看到时记一次，Step 结束时再记一次；
- `changed_during_step` 标记；
- 指向 `artifact_version_id`（≤ 32 MiB 时存内容寻址副本）或“外部引用 + 校验和 + 校验状态（done/pending/failed）”；
- `certainty`：`api` 级观测要标出“可能只读了一部分，或另有索引文件未记录”；`declared_unconfirmed` 和“未佐证”也放在这里。

**每个 Step**：
- `observers`：实际启用的机制及版本；
- `reads_complete`：这个机制组合在这个 Step 上是否覆盖了所有读取路径，例如 Seatbelt 正常时为 true；只有审计钩子而 cell 调用了子进程时为 false。
- 有了它，“没有读取边”才能和“没观测到”区分开，等级计算才不会把没观测到当成没有依赖。
- 降级原因（例如 `sandbox_unavailable`、`report_timeout`、`truncated`）。

### 7.4 项目外文件、大文件、远端文件

- **项目外的文件**：
  - 只记录位于“已登记外部根目录”下的读取，例如用户配置的数据目录、参考基因组目录，以及 agent 或 Run 声明过的路径。Python 标准库、site-packages、系统库一律丢掉（Seatbelt profile 本来就只报告列出的根）。
  - 外部文件默认不复制内容，只存引用 + 大小 + mtime + sha256，跨项目同步时也不带内容。
  - UI 显示为“外部输入”。
- **超过 32 MiB 的文件**：
  - 存引用 + 校验和。哈希异步计算，按 stat 身份缓存。按本机 2.7 GiB/s 算，10 GiB 约 4 s，网络 FS 会慢一到两个数量级【推断】。
  - 哈希没算完之前，边的校验状态为 pending，等级计算可以暂时按 stat 身份处理并在 UI 上注明。
  - mmap 或部分读取一律记为对整个文件的依赖。
- **远端文件**：
  - 边记为 `context_id + 绝对路径`，在远端算 `sha256sum`（或 `shasum -a 256`），缓存同样按远端 stat 身份。
  - 不同步内容。共享 FS 上的超大文件（例如 100 GB 的 BAM）允许“只有 stat 身份、未校验”的状态，等级上要和已校验的区分开。
  - 远端 Seatbelt 不适用；远端的观测靠 `LD_PRELOAD`、strace 和作业包装器，事后把日志拉回来收割。

---

## 8. 开放风险

1. **Seatbelt 依赖已标 DEPRECATED 的 `sandbox-exec`，以及统一日志的报告格式**。两者都是非公开契约。
   - 只在 macOS 27.0 上测过。
   - 非 admin 用户能否运行 `log stream` 没有验证。
   - 报告的去重规则只测出了经验行为（同一突发内合并，突发之间至少报告一次）。
2. **Linux、Windows、SSH、WSL 一个数字都没有**，第 2、5 节对应部分全部来自文档。`LD_PRELOAD` 方案在第 7.2 节的估计里权重最大，最需要补测。
3. **R 的 arrow、hdf5r 仍未实测**（原因见第 3.2 节）。补测需要两个条件：网络能访问 Apache/GitHub 的下载地址，以及用户同意安装 Homebrew 的 `hdf5`。
4. **本机留下的安装**：
   - **Homebrew R 4.6.2 及其依赖**：由用户自己执行 `brew install r` 安装，我这边的安装命令被自动权限分类器拦下了。卸载用 `brew uninstall r`，再视需要用 `brew autoremove` 清理只为它装的依赖。
   - **CRAN 包**（data.table、readr 及其依赖，包括 vroom）：装在会话临时目录 `/private/tmp/claude-501/s/502601026691/scratchpad/Rlib`，没有写进 Homebrew 的 site-library。arrow 和 hdf5r 安装失败，没有留下东西。
   - **Python 虚拟环境**：在同一临时目录的 `venv-protob`，装有 pandas、pyarrow、h5py、anndata、pysam、polars 及其依赖。
   - 编译出的 `openlog.dylib` 和测试二进制也在这个临时目录里。删除整个临时目录即可清理以上 Python 和 R 包。
   - 除 R 之外，系统和 Homebrew 都没有改动。
5. **入口包装依赖库的公开 API 形状**，库升级（例如 pandas 改变 parquet 的读取路径）会悄悄失效。P1 需要有针对各库的回归用例。实测过一个例子：pandas 3 的 `read_parquet` 已经不经过 Python `open` 了。
6. **mmap 用例在 Seatbelt 下出现过一次 17 → 192 ms**，没有复测，原因不明。
7. **第 7.2 节的占比都是估计**。原型 A 也没有在本机找到真实的 Wisp REPL 会话，所以没有真实会话的读取方分布可以校准。P1 上线后应该用 `mechanism` 字段统计真实分布。

---

## 9. 文件清单

- `py/readers_coverage.py`：逐库覆盖，四种机制同时测。
- `py/hook_overhead.py`：审计钩子开销。
- `py/entry_shims.py`：入口包装。
- `py/hash_throughput.py`：哈希吞吐。
- `macos/openlog.c`：DYLD 拦截器。
- `macos/reader.c`：签名测试用的 C 程序。
- `macos/probes.sh`：fs_usage、dtrace、atime、FSEvents、DYLD 一组探针。
- `macos/fsevents_probe.c`：FSEvents 读事件探针。
- `macos/sandbox_report_probe.py`、`sandbox_report_dedup_scale.py`、`sandbox_report_dedup_window.py`：Seatbelt 召回率、规模和去重。
- `macos/sandbox_kernel_cells.py`：Seatbelt 下的 cell 级归属。
- `macos/fd_sampling_probe.py`：fd 采样召回率。
- `r/trace_reads.R`：R 连接追踪和入口追踪。
- `r/run_r_coverage.py`：R 覆盖驱动，叠加 Seatbelt 和直接启动 `exec/R` 的 DYLD 两轮。
- `results/`：以上脚本的原始输出。`sandbox_report_burst_macos.txt` 记录的是一次内联运行的结果。
