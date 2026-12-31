# 安装 Rail Explorer CLI 和 Skill

1. 打开 [最新正式版](https://github.com/Sowevo/RailExplorer/releases/latest)，核对标签为 `v数字.数字.数字`。从**同一版**下载对应平台包、`rail-explorer-skill.zip` 和 `SHA256SUMS`。用 SHA-256 校验两个包，校验失败立即停止。无需 Python、Docker 或 Rust。
2. 解压到用户可写的独立目录，保留 `demo.db`。将程序目录加入当前会话的 PATH，或直接使用绝对路径。若旧 Python 版也叫 `rail`，请分开安装并核对实际执行文件。
3. 将 Skill 压缩包中的 `rail-explorer` 目录放到当前 Agent 的技能目录，阅读其中的 `SKILL.md`。如已有用户修改，请保留并说明安装位置。
4. 在解压目录运行以下命令。Windows 用 `.\rail.exe`，其他平台若未设置 PATH 用 `./rail`。确认版本与标签一致，检查结果包含 `"ok":true`，测试路线距离为 2,245.9 米。报告版本、安装路径、Skill 路径和验证结果。

```sh
rail --version
rail preview --help
rail data list --offline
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

安装验证只用自带的虚拟轨道，不必提前下载地区库。首次真实查询时按需使用 `--region china` 或 `--region japan`，CLI 会校验并安装对应的 v3 数据库。用户已有本地库时传 `--db 文件路径`，不会触发自动下载。升级兼容的程序可复用原库。

```sh
rail route --region china --mode rail --from 北京南 --to 上海虹桥 --line 京沪高铁 -o jinghu.kml --preview jinghu.png
```

用户要求离线时加 `--offline`，只使用已有数据库，去掉 PNG 预览参数。单独给已有 KML 生成图片用 `rail preview jinghu.kml -o map.png`，只需联网请求可见底图，不需要地区数据库。详见[使用说明](https://github.com/Sowevo/RailExplorer#自动管理地区数据库)。地图数据 © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright)，ODbL 1.0。
