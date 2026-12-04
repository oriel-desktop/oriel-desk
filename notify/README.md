# oriel-notify

oriel 桌面的通知服务：在会话总线上当 `org.freedesktop.Notifications` 的服务器（[通知规范](https://specifications.freedesktop.org/notification-spec/) 1.2），把程序发来的通知留着，直到用户处理掉；显示交给界面，oriel-shell 和 oriel-desk 都通过 socket 订阅它，所以两边可以同时显示同一批通知，界面重载也不会丢。它是一个用户服务（`oriel-notify.service`，随 `oriel-session.target` 启动），socket 是 `$XDG_RUNTIME_DIR/oriel/notify.sock`，协议见 [IPC.md](IPC.md)，用 [oriel-ipc](../oriel-ipc) 实现。

它放在 oriel-desk 的仓库里（`notify/`，和界面同一个 Cargo workspace，`cargo build -p oriel-notify`），以前是单独的 oriel-notify 仓库；单元是 `../systemd/oriel-notify.service`。

## 做什么

- **收**：`Notify`、`CloseNotification`、`GetCapabilities`、`GetServerInformation`，发 `NotificationClosed` 和 `ActionInvoked`。支持按钮、正文标记和链接（由界面解释）、`replaces_id`、`urgency`、`resident`、`transient`、`suppress-sound`、`sound-name`/`sound-file`、`desktop-entry`、`category`；图片按规范的顺序取 `image-data`（写成 PNG 文件）、`image-path`、`app_icon`。
- **留**：所有没处理的通知，最多 200 条，再多时挤掉最旧的。不存盘：服务重启后清空。
- **定**：几个界面不能各自决定的事：要不要弹出（勿扰时、只是替换已有的那条时不弹），放不放提示音（只放一次）。弹出后显示多久是界面的事；`transient` 的通知到时间由服务关掉。
- **记**：勿扰（`quiet`）和提示音（`sound`）两个开关，存在 `$XDG_STATE_HOME/oriel-notify/settings.json`（`--settings` 或 `ORIEL_NOTIFY_SETTINGS` 可以改）。

总线名已经被别人占着时（比如另一个通知程序），它排队等那个程序放手，socket 照常工作。它不带 D-Bus 自动启动文件，免得在别的桌面里抢这个名字。

## 命令行

不带子命令时就是服务本身。带子命令时连接正在运行的服务：

```sh
oriel-notify list           # 打印现有的通知，新的在前
oriel-notify watch          # 每有变化打印一行
oriel-notify dismiss 7
oriel-notify clear
oriel-notify quiet [on|off]
```

发通知用 `notify-send`。

## 测试

```sh
cargo test
```

`tests/service.rs` 起一个自己的 `dbus-daemon`，在临时目录里运行真正的程序；没有 `dbus-daemon` 时跳过。

## 许可证

MIT，见 [LICENSE](../LICENSE)。
