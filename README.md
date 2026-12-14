<p align="center">
  <img src="assets/logo.png" width="110" height="110" alt="FastTagViewer Logo" />
</p>

<h1 align="center">FastTagViewer</h1>

<p align="center">
  <b>纯 Rust 打造的极速图片打标与数据集清洗查看器（ACDSee 风格轻量化替代）</b><br/>
  单文件独立 Windows 可执行程序 · 零运行库依赖 · 面向万级本地/局域网 SMB 公盘图片高频清洗场景
</p>

---
![Uploading image.png…]()

## 核心特性

- **极致轻快与流畅**：纯 Rust + `egui`/`eframe` GPU 渲染，集成 `zune-jpeg` SIMD 解码与 `fast_image_resize` 硬件加速缩放；4 级可抢占后台解码线程池 + 视口过期任务瞬间取消，轻松应对局域网公盘（`X:\`）和 2 万张大图目录。
- **高效键盘打标流**：
  - 支持主键盘 + 小键盘 `1~9` 多标签切换、`0` 清空标签，且可在设置中**自定义 1~9 与 0 的按键映射**（如改成 `Q/W/E/A/S/D` 方便左手打标）。
  - 支持「**标签唯一**」模式（单选替换）与「**打标自动下一张**」，所有偏好自动持久化。
  - **连续 `Shift + →` / `Shift + ←` 扫选**：像资源管理器一样按住快速框选几百张图，上方大图 0ms 实时跟随预览，松手一键批量打标。
- **方式 B 零污染存储 & 标签自动跟随**：
  - 所有标签索引与本机 SSD 缩略图缓存均保存在 `%LOCALAPPDATA%\FastTagViewer\`，**绝不在原始图片目录或公盘写入任何多余文件**。
  - 软件内执行「移动」「复制」「Ctrl+C/X/V 粘贴」「按标签分文件夹归类」「F2 重命名」时，图片标签**自动跟随同步**。
- **原生 Windows 剪贴板互通**：原生 Win32 `CF_HDROP` 剪贴板支持，可与 Windows 资源管理器、微信、QQ 直接互相复制/粘贴图片文件。
- **ACDSee 经典三栏布局 + 护眼双主题**：
  - 左侧异步懒加载目录树（粘贴路径回车自动展开并定位），中部缩放/平移大图预览，底部胶片条 / 多行网格自适应虚拟化相册。
  - 深色炭灰 / 浅色柔雾灰白 / 跟随系统三模式，拒绝刺眼纯黑纯白。

---

## 默认快捷键一览

| 快捷键 | 功能说明 |
| :--- | :--- |
| `1` ~ `9`（主键盘 / 小键盘，可自定义） | 为选中图片打上 / 取消对应标签 |
| `0`（主键盘 / 小键盘，可自定义） | 清空选中图片的所有标签 |
| `←` / `→` | 切换上一张 / 下一张图片 |
| `Shift + ←` / `Shift + →` | 连续扩展 / 回退多选图片 |
| `Ctrl + 左键` / `Shift + 左键` | 增减单选 / 区间连选 |
| `Ctrl + A` / `Esc` | 全选当前视图 / 取消多选与剪切状态 |
| `Ctrl + C` / `Ctrl + X` / `Ctrl + V` | 复制 / 剪切 / 粘贴文件（标签自动跟随） |
| `Ctrl + Z` | 撤销上一次打标改动 |
| `F2` / `F5` | 重命名当前图片（锁定扩展名）/ 刷新当前目录 |
| `Delete` / `Shift + Delete` | 移入 Windows 回收站 / 彻底永久删除 |
| `Ctrl + L` 或 `Alt + D` | 聚焦并全选顶部地址栏 |
| `Ctrl + F` | 聚焦文件名快速搜索 |
| `滚轮` / `双击` / `Space` | 缩放预览图 / 复位 100% |

---

## 从源码构建（Windows）

需要 Rust 工具链（`x86_64-pc-windows-gnu` + MinGW `windres`，或 `x86_64-pc-windows-msvc`）：

```powershell
cargo test
cargo build --release
```

编译产物位于 `target\release\fast_tag_viewer.exe`，为单文件绿色版，无需安装额外运行库即可运行。

---

## 作者与许可声明

- **作者**：AlexRhine
- **邮箱**：`270065495@qq.com`
- **GitHub**：[https://github.com/AlexRhine/FastTagViewer](https://github.com/AlexRhine/FastTagViewer)
- **开源协议**：[PolyForm Noncommercial License 1.0.0](LICENSE)

> **开源与免费使用声明**：本软件为开源免费软件，欢迎学习交流及个人/非商业自由使用；严禁任何形式的二次打包、倒卖或商业售卖行为。
