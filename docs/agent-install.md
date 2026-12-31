# 安装 Rail Explorer CLI 和 Skill

1. 打开 [最新正式版](https://github.com/Sowevo/RailExplorer/releases/latest)，核对标签为 `v数字.数字.数字`。从**同一版**下载对应平台包、`rail-explorer-skill.zip` 和 `SHA256SUMS`。用 SHA-256 校验两个包，校验失败立即停止。无需 Python、Docker 或 Rust。
2. 解压到用户可写的独立目录，保留 `demo.db`。将程序目录加入当前会话的 PATH，或直接使用绝对路径。若旧 Python 版也叫 `rail`，请分开安装并核对实际执行文件。
3. 将 Skill 压缩包中的 `rail-explorer` 目录放到当前 Agent 的技能目录，阅读其中的 `SKILL.md`。如已有用户修改，请保留并说明安装位置。
4. 在解压目录运行以下命令。Windows 用 `.\rail.exe`，其他平台若未设置 PATH 用 `./rail`。确认版本与标签一致，检查结果包含 `"ok":true`，测试路线距离为 2,245.9 米。报告版本、安装路径、Skill 路径和验证结果。

```sh
rail --version
rail validate --db demo.db
rail route --offline --db demo.db --from Start --via Hub --to End --summary
```

| 系统 | 下载文件 |
|---|---|
| Linux x86-64 | `rail-explorer-linux-x86_64.tar.gz` |
| Linux ARM64 | `rail-explorer-linux-aarch64.tar.gz` |
| macOS Intel | `rail-explorer-macos-x86_64.tar.gz` |
| macOS Apple 芯片 | `rail-explorer-macos-aarch64.tar.gz` |
| Windows x64 | `rail-explorer-windows-x86_64.zip` |

Linux 包面向 glibc 系统。macOS 和 Windows 包未做开发者证书签名。遵守设备安全策略。Linux 可用 `sha256sum`，macOS 可用 `shasum -a 256`，Windows 可用 `Get-FileHash -Algorithm SHA256`。

## 需要真实路线时

安装测试用的是虚拟轨道。用户已有 v3 数据库时直接复用。否则按需打开[中日数据库](https://github.com/Sowevo/RailExplorer/releases/tag/data-v3-20261230)，下载所需的 `china.zip` 或 `japan.zip` 和**数据发布页**中的 `SHA256SUMS`，核对后分别解压至 `china` 或 `japan` 文件夹。每个文件夹内的数据库都叫 `rail.db`，请分开存放。升级 CLI 可保留原 v3 库。

```sh
rail validate --db china/rail.db --region china
rail route --db china/rail.db --mode rail --from 北京南 --to 上海虹桥 --line 京沪高铁 -o jinghu.kml
```

程序本身全程离线。用户要求离线时禁止代为联网下载。其他地区可通过 `rail index` 从本地 OSM PBF 建库。地图数据 © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright)，ODbL 1.0。
