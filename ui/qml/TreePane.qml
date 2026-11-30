import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import org.deepin.dtk 1.0 as D
import "kinds.js" as K

/// 中栏：对象树（服务 → 路径 → 接口 → 方法/信号/属性）——新界面的主体
Rectangle {
    id: root

    /// 当前选中的节点 id（由本组件自己维护，供高亮用）
    property string selectedId: ""
    /// 右键菜单当前指向的节点
    property var menuTarget: null
    property double startRequest: 0
    property string startBus: ""
    property string startName: ""
    property string startError: ""
    readonly property bool canStart: tree.ready && tree.serviceInfo.activatable === true
                                     && !tree.serviceInfo.owner
    readonly property bool starting: startRequest !== 0 && startBus === tree.bus
                                     && startName === tree.service

    signal nodeSelected(var row)
    signal readPropertyRequested(var node)
    signal serviceStarted(string bus)

    color: theme.surface

    /// 上次滚动到的 focus 节点，避免用户手动展开时被反复拽走
    property string lastFocus: ""

    function activate(n) {
        root.selectedId = n.id !== undefined ? n.id : ""
        root.nodeSelected(n)
    }

    function scrollToFocus() {
        var rows = tree.rows
        for (var i = 0; i < rows.length; ++i) {
            if (rows[i].id === tree.focusId) {
                list.positionViewAtIndex(i, ListView.Contain)
                return
            }
        }
    }

    Connections {
        target: tree
        function onServiceChanged() {
            root.selectedId = ""
            root.lastFocus = ""
            root.startError = ""
        }
        function onRowsChanged() {
            if (tree.focusId !== "" && tree.focusId !== root.lastFocus) {
                root.lastFocus = tree.focusId
                Qt.callLater(root.scrollToFocus)
            }
        }
    }

    Connections {
        target: bridge
        function onCallFinished(id, result) {
            if (id !== root.startRequest)
                return
            var selected = root.starting
            root.startRequest = 0
            if (result.ok) {
                if (selected)
                    tree.refresh()
                root.serviceStarted(root.startBus)
            } else if (selected) {
                root.startError = result.error || "总线未返回错误详情"
            }
        }
    }

    function esc(t) {
        return ("" + t).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
    }

    /// 签名的纯文本形式（参数 + 返回值），整体用一种颜色显示
    function sigPlain(m) {
        var parts = []
        if (m.argText !== undefined && m.argText !== "")
            parts.push(m.argText)
        if (m.retText !== undefined && m.retText !== "")
            parts.push(m.retText)
        if (parts.length === 0)
            return (m.detail !== undefined) ? m.detail : ""
        return parts.join("  ")
    }

    function buildTooltip(n) {
        var s = K.label(n.kind) + "   " + n.name + "\n"
        if (n.argText) s += "参数:  " + n.argText + "\n"
        if (n.retText) s += "返回:  " + n.retText + "\n"
        if (n.path) s += "路径:  " + n.path + "\n"
        if (n.iface) s += "接口:  " + n.iface + "\n"
        if (n.member) s += "成员:  " + n.member + "\n"
        if (n.argType) s += "类型:  " + n.argType + "\n"
        if (n.access) s += "方向/访问:  " + n.access + "\n"
        return s + "\n右键可加入监听列表"
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        // ---------------------------------------------------------- 标题栏
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: 36
            color: theme.surfaceAlt

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 10
                anchors.rightMargin: 6
                spacing: 6

                Label {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 40
                    text: tree.service === "" ? "对象树" : tree.service
                    color: theme.text
                    font.bold: true
                    font.pixelSize: 12
                    elide: Text.ElideMiddle
                }

                D.TextField {
                    Layout.preferredWidth: 130
                    Layout.minimumWidth: 0
                    Layout.maximumWidth: 150
                    Layout.fillWidth: true
                    implicitHeight: 26
                    placeholderText: "过滤本树"
                    font.pixelSize: 11
                    onTextChanged: tree.filter = text
                }

                D.CheckBox {
                    text: "精简"
                    implicitHeight: 26
                    checked: tree.hideStandard
                    onToggled: tree.hideStandard = checked
                    font.pixelSize: 11
                    D.ToolTip {
                        visible: parent.hovered
                        text: "隐藏 org.freedesktop.DBus.* 标准接口"
                    }
                }

                // 展开/折叠/定位 这些收进菜单，窄面板才放得下
                D.ToolButton {
                    text: "⋯"
                    implicitWidth: 28
                    implicitHeight: 24
                    enabled: tree.service !== ""
                    onClicked: treeMenu.popup()
                    D.ToolTip {
                        visible: parent.hovered
                        text: "更多操作"
                    }
                }
            }

            Rectangle {
                anchors.bottom: parent.bottom
                width: parent.width
                height: 1
                color: theme.border
            }
        }

        // ---------------------------------------------------------- 空状态
        ColumnLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            visible: tree.service === "" || tree.rows.length === 0
            spacing: 8

            Item { Layout.fillHeight: true }

            Label {
                Layout.fillWidth: true
                horizontalAlignment: Text.AlignHCenter
                text: tree.service === ""
                      ? "从左侧选一个服务\n\nSonde 会把它的对象路径、接口、方法、信号、属性层层展开"
                      : (!tree.ready ? "正在发现对象路径…"
                                     : (tree.error !== "" ? (root.canStart ? tree.error : "⚠   " + tree.error)
                                                          : (tree.filter !== "" ? "没有匹配的对象或接口"
                                                                                : "这个服务没有提供可展示的对象")))
                color: tree.error !== "" && !root.canStart ? theme.error : theme.textDim
                wrapMode: Text.WordWrap
                font.pixelSize: 13
            }

            D.Button {
                Layout.alignment: Qt.AlignHCenter
                visible: root.canStart
                enabled: root.startRequest === 0
                text: root.starting ? "正在启动…" : "启动服务"
                onClicked: {
                    root.startError = ""
                    root.startBus = tree.bus
                    root.startName = tree.service
                    root.startRequest = bridge.startService(root.startBus, root.startName)
                    if (root.startRequest === 0)
                        root.startError = "D-Bus 核心不可用"
                }
            }

            Label {
                Layout.fillWidth: true
                Layout.leftMargin: 12
                Layout.rightMargin: 12
                horizontalAlignment: Text.AlignHCenter
                visible: root.startError !== ""
                text: "启动失败：" + root.startError
                textFormat: Text.PlainText
                wrapMode: Text.Wrap
                color: theme.error
                font.pixelSize: 12
            }

            Item { Layout.fillHeight: true }
        }

        // ---------------------------------------------------------- 树
        ListView {
            id: list
            Layout.fillWidth: true
            Layout.fillHeight: true
            visible: tree.rows.length > 0
            clip: true
            model: tree.rows
            D.ScrollBar.vertical: D.ScrollBar {}
            reuseItems: true
            cacheBuffer: 2000

            delegate: D.ItemDelegate {
                id: row
                required property var modelData

                width: list.width
                height: 28
                leftPadding: 6 + modelData.depth * 15
                rightPadding: 8

                highlighted: modelData.id === root.selectedId
                background: Rectangle {
                    color: row.highlighted ? theme.selected
                                           : (row.hovered ? theme.hover : "transparent")
                }

                onClicked: {
                    root.menuTarget = row.modelData
                    root.activate(row.modelData)
                }

                // 双击：属性直接读值；其余节点展开/收起。
                // 注意不能用 hasChildren 判断——未加载的节点 children 为空，
                // 那样双击就毫无反应（用户会以为"点不开"）。
                onDoubleClicked: {
                    root.menuTarget = row.modelData
                    root.activate(row.modelData)
                    if (row.modelData.kind === "property")
                        root.readPropertyRequested(row.modelData)
                    else if (row.modelData.kind !== "arg")
                        tree.toggle(row.modelData.id)
                }

                TapHandler {
                    acceptedButtons: Qt.RightButton
                    onTapped: {
                        root.menuTarget = row.modelData
                        root.activate(row.modelData)
                        nodeMenu.popup()
                    }
                }

                // 纯文本 Row + 显式宽度：**elide 对 Text.RichText 无效**，
                // 富文本标签永远不会省略、只能被父级硬裁。
                // 所以拆成两个纯文本 Label（名称 / 签名），签名整体用强调色，
                // 名称宽度用 TextMetrics 量出来，两者都能正确省略。
                contentItem: Row {
                    id: rowContent
                    spacing: 6

                    readonly property string signature: root.sigPlain(row.modelData)
                    // 量名称宽度（非 Item，Row 会忽略）
                    TextMetrics {
                        id: nameMetrics
                        font.family: "monospace"
                        font.pixelSize: 12
                        text: row.modelData.name
                    }
                    TextMetrics {
                        id: badgeMetrics
                        font.family: "monospace"
                        font.pixelSize: 9
                        font.bold: true
                        text: K.shortLabel(row.modelData.kind)
                    }

                    readonly property real avail: Math.max(0, row.width - row.leftPadding
                                                          - row.rightPadding
                                                          - arrowItem.width - 12
                                                          - (badgeMetrics.advanceWidth + 10))

                    Item {
                        id: arrowItem
                        width: 14
                        height: row.height
                        Label {
                            anchors.centerIn: parent
                            text: row.modelData.hasChildren
                                  ? (row.modelData.expanded ? "▾" : "▸") : ""
                            color: theme.textDim
                            font.pixelSize: 11
                        }
                        MouseArea {
                            anchors.fill: parent
                            enabled: row.modelData.hasChildren
                            onClicked: tree.toggle(row.modelData.id)
                        }
                    }

                    Rectangle {
                        id: badgeRect
                        width: badgeMetrics.advanceWidth + 10
                        height: 16
                        y: (row.height - height) / 2
                        radius: 2
                        color: "transparent"
                        border.width: 1
                        border.color: K.colorFor(theme, row.modelData.kind)
                        Label {
                            anchors.centerIn: parent
                            text: K.shortLabel(row.modelData.kind)
                            color: K.colorFor(theme, row.modelData.kind)
                            font.pixelSize: 9
                            font.bold: true
                        }
                    }

                    Label {
                        id: nameLabel
                        width: Math.max(0, Math.min(nameMetrics.advanceWidth + 2,
                                                   rowContent.avail * (rowContent.signature ? 0.55 : 1)))
                        height: row.height
                        verticalAlignment: Text.AlignVCenter
                        text: row.modelData.name
                        color: theme.text
                        elide: Text.ElideRight
                        font.family: "monospace"
                        font.pixelSize: 12
                    }

                    // 签名（参数 + 返回值）：整体强调色，占剩下的宽度
                    Label {
                        width: Math.max(0, rowContent.avail - nameLabel.width
                                           - rowContent.spacing)
                        height: row.height
                        verticalAlignment: Text.AlignVCenter
                        text: rowContent.signature
                        color: theme.accent
                        elide: Text.ElideRight
                        font.family: "monospace"
                        font.pixelSize: 11
                    }
                }

                D.ToolTip {
                    visible: parent.hovered
                    delay: 900
                    text: root.buildTooltip(row.modelData)
                }
            }
        }
    }

    // ------------------------------------------------------------------ 头部菜单
    D.Menu {
        id: treeMenu
        D.MenuItem {
            text: "查看服务详情"
            enabled: tree.service !== ""
            onTriggered: {
                root.selectedId = ""
                root.nodeSelected(null)
            }
        }
        D.MenuItem {
            text: "定位到本服务的对象"
            enabled: tree.ready && tree.focusId !== ""
            onTriggered: {
                tree.locateService()
                Qt.callLater(root.scrollToFocus)
            }
        }
        D.MenuItem {
            text: "全部展开"
            enabled: tree.ready && tree.rows.length > 0
            onTriggered: tree.expandAll()
        }
        D.MenuItem {
            text: "全部折叠"
            enabled: tree.ready && tree.rows.length > 0
            onTriggered: tree.collapseAll()
        }
        D.MenuSeparator {}
        D.MenuItem {
            text: "重新内省"
            enabled: tree.service !== ""
            onTriggered: tree.refresh()
        }
    }

    // ------------------------------------------------------------------ 右键菜单
    D.Menu {
        id: nodeMenu

        D.MenuItem {
            text: "加入过滤条件"
            visible: root.menuTarget !== null && root.menuTarget.kind !== "arg"
            onTriggered: {
                var n = root.menuTarget
                msgFilter.addQuery(K.filterTerm(n.kind, n.dest, n.path, n.iface, n.member))
            }
        }
        D.MenuItem {
            text: "读取该属性"
            visible: root.menuTarget !== null && root.menuTarget.kind === "property"
            onTriggered: root.readPropertyRequested(root.menuTarget)
        }
        D.MenuItem {
            text: root.menuTarget !== null && root.menuTarget.expanded ? "折叠" : "展开"
            visible: root.menuTarget !== null && root.menuTarget.kind !== "arg"
            onTriggered: tree.toggle(root.menuTarget.id)
        }
        D.MenuSeparator {}
        D.MenuItem {
            text: "复制名称"
            onTriggered: clip.put(root.menuTarget ? root.menuTarget.name : "")
        }
        D.MenuItem {
            text: "复制签名"
            visible: root.menuTarget !== null && root.menuTarget.argText !== ""
            onTriggered: clip.put(root.menuTarget.argText + " " + root.menuTarget.retText)
        }
        D.MenuItem {
            text: "复制路径"
            visible: root.menuTarget !== null && root.menuTarget.path !== ""
            onTriggered: clip.put(root.menuTarget ? root.menuTarget.path : "")
        }
        D.MenuItem {
            text: "复制「接口.成员」"
            visible: root.menuTarget !== null && root.menuTarget.iface !== ""
                     && root.menuTarget.member !== ""
            onTriggered: clip.put(root.menuTarget.iface + "." + root.menuTarget.member)
        }
    }

    Clip { id: clip }
}
