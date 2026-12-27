<img src="ui/icons/app.png" width="84" alt="花笺的花瓣与星芒图标">

# 花笺 PetalClip

Windows x64 本地剪贴板管理器，由白楪维护。按快捷键搜索复制过的文字和图片，选中后粘贴回原窗口。使用 Rust 和 Slint 绘制界面，无 WebView、AI、云同步、遥测或自动更新。

## 项目来源与许可

本项目基于 Max Nardit 的 [Beetroot（mnardit/beetroot-releases）](https://github.com/mnardit/beetroot-releases)，参考版本为 [1.6.7](https://github.com/mnardit/beetroot-releases/tree/87983ce)。花笺是独立维护的非官方原生改版，沿用部分搜索逻辑、主题和操作图标，重新实现了 Windows 集成、存储和界面。原项目及本仓库代码采用 [Apache License 2.0](LICENSE)，署名见 [NOTICE](NOTICE)。Slint 按[其桌面许可](SLINT-LICENSE.md)使用。

## 0.3.1 窗口修复

- 五种渐变主题的设置面板使用带圆角的背景，去除四角残留的半透明直角。
- 主窗口切换焦点或收到截图重绘请求时保持无边框，保留搜索框和设置输入控件的焦点事件。

## 0.3.0 有哪些变化

- 新增原创花瓣星芒图标，默认主题为「花笺 · 马卡龙」。渐变延伸到设置页，长文本保留浅色底。
- 窗口显示和尺寸变化时检查 Windows 标题栏与边框，恢复无边框内容区。
- 参考 [Beetroot 1.6.8](https://github.com/mnardit/beetroot-releases/releases/tag/v1.6.8) 的应用排除功能，在「设置 → 常规 → 历史与搜索 → 排除应用」填写进程文件名，例如 `notepad.exe, example.exe`。保存后，来源匹配的新复制内容不会进入历史。已有记录不变，来源无法识别时仍会记录。
- 为兼容旧版，程序文件、数据目录和启动项保留原有内部名称。升级前请退出旧版，解压完整发布包后运行 `beetroot-native.exe`。

## 使用

- 文字、HTML、PNG 和资源管理器单张 PNG 文件复制；后台使用 Windows 剪贴板事件。
- 默认 `Ctrl+反引号` 呼出，Enter 或双击粘贴，Esc 隐藏。Ctrl+P 预览，Alt+T 本地文字工具。
- 搜索、收藏、备注、来源筛选、批量操作、按需 Windows OCR。
- 图片列表显示缩略图：后台单线程按可见范围解码，最多缓存 48 张 128×80 缩略图，隐藏窗口时释放。
- 托盘菜单、暂停、开机启动；主题、字号、热键、纯文本/原格式粘贴可配置。
- 快捷键设置点击录入框后直接按组合键，Esc 取消、Tab 移开；保存后生效，被占用时保留原绑定。
- SQLite 持久化，自包含备份与 JSON 导入导出；首次启动只读导入旧版历史，保留原库。
- 设置按常规、外观、数据和关于分组；备注提供完整的编辑区域，窗口使用原生圆角。
- 「外观 → 主题」提供花笺马卡龙、莓粉薄荷、桃柠苏打、薄荷晴空、紫藤蜜桃五款晕染主题。下拉选择后可看配色预览，保存后应用到主窗口。背景为内置静态图片。
- 在“设置 → 数据 → 更改目录并重启”选择已创建的本地空文件夹，复制并验证历史、图片和已保存设置后重启，原目录保留。

默认历史上限 500 条。初始数据位置为 `%LOCALAPPDATA%\BeetrootNative`；更改后的位置记录在 `%LOCALAPPDATA%\BeetrootNativeHost\profile.json`。指定 `--profile` 的独立实例不能更改默认数据位置。迁移使用已保存的设置，请先保存偏好再更改目录。旧版的主题、开机启动等偏好不自动复制，请在原生版设置中调整。

自动粘贴只接受呼出时保存、仍有效的目标窗口；目标变化或修饰键未释放时只复制。密码管理器排除标记会阻止记录。PNG 限制 16 MiB、16,777,216 像素和 64 MiB 解码分配；OCR 另受 Windows 语言包及图片边长限制。

## 构建与测试

在 Windows x64 的 MSVC 开发者终端中，安装 Windows SDK（含 rc.exe）和 Rust 1.95，执行 `cargo build --release --locked`。测试：`cargo test --release --locked`。构建产物为 `target/release/beetroot-native.exe`。

运行 `native-runtime-test --run-owned-tests --app-exe <绝对exe路径>` 可执行显式验收：先保存原剪贴板所有可物化格式，只向自己的测试窗口注入输入，最后恢复剪贴板。无法完整保存时会在写入前中止。此工具不会由应用自动运行。

运行 `beetroot-native --smoke --profile <独立测试目录> --ui-checks` 可执行鼠标命中验收，检查分类、缩略图、多选、备注、设置、暂停与关闭。它会在指定目录写入合成记录和界面截图，不操作系统剪贴板。不要指定真实历史目录。

原项目及搜索算法、图标与主题的版权归各自作者；见 LICENSE、NOTICE 和第三方许可证。设置中的“关于”包含 Slint attribution。
