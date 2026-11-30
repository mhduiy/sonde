import QtQuick
import QtQuick.Controls
import org.deepin.dtk 1.0 as D
import QtQuick.Layouts

/// 左栏：总线上的服务。搜索框就在服务列表正上方——它搜的就是服务。
Rectangle {
    id: root

    property string bus: "session"
    signal serviceActivated(string dest)

    color: theme.surface

    property var names: []
    property var runningByName: ({})
    property string snapshotError: ""
    property double requestId: 0
    property string query: ""

    /// 唯一名（:1.x）排到已知服务后面，再按名字排序
    property var filtered: {
        var q = root.query.toLowerCase()
        var wellKnown = []
        var unique = []
        for (var i = 0; i < root.names.length; ++i) {
            var n = root.names[i]
            if (q !== "" && n.toLowerCase().indexOf(q) < 0)
                continue
            if (n.charAt(0) === ":")
                unique.push(n)
            else
                wellKnown.push(n)
        }
        return wellKnown.concat(unique)
    }

    property int wellKnownCount: {
        var c = 0
        for (var i = 0; i < root.names.length; ++i)
            if (root.names[i].charAt(0) !== ":")
                ++c
        return c
    }

    function refresh() {
        if (requestId === 0)
            requestId = bridge.listServices(root.bus)
    }

    onBusChanged: {
        requestId = 0
        names = []
        runningByName = ({})
        snapshotError = ""
        refresh()
    }
    Component.onCompleted: refresh()

    Timer {
        interval: 3000
        running: root.visible
        repeat: true
        onTriggered: root.refresh()
    }

    Connections {
        target: bridge
        function onInspectionFinished(id, result) {
            if (id !== root.requestId)
                return
            root.requestId = 0
            root.snapshotError = result.error || ""
            if (!result.services)
                return

            var next = Object.keys(result.services).sort()
            root.runningByName = result.services
            if (next.length !== root.names.length || next.some((name, i) => name !== root.names[i])) {
                var wasEmpty = root.names.length === 0
                root.names = next
                if (wasEmpty)
                    root.scrollToService()
            }
        }
    }

    function scrollToService() {
        var idx = root.filtered.indexOf(tree.service)
        if (idx >= 0)
            Qt.callLater(function () { list.positionViewAtIndex(idx, ListView.Contain) })
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        // ---------------------------------------------------------- 标题 + 搜索
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: 66
            color: theme.surfaceAlt

            ColumnLayout {
                anchors.fill: parent
                anchors.leftMargin: 8
                anchors.rightMargin: 8
                anchors.topMargin: 6
                anchors.bottomMargin: 6
                spacing: 4

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6

                    Label {
                        text: "服务"
                        color: theme.text
                        font.bold: true
                        font.pixelSize: 12
                    }
                    Item { Layout.fillWidth: true }
                    Label {
                        text: root.filtered.length + " / " + root.names.length
                          + "（已知 " + root.wellKnownCount + "）"
                        color: theme.textFaint
                        font.pixelSize: 10
                    }
                    D.ToolButton {
                        text: "⟳"
                        implicitWidth: 24
                        implicitHeight: 22
                        onClicked: root.refresh()
                        // 提示必须写成显式的 D.ToolTip 子项：D.ToolTip 没有
                        // attached 属性，`ToolTip.visible: hovered` 那种写法由
                        // Qt 的 QQuickToolTipAttached 实例化，拿到的是**模板**
                        // ToolTip（白底黑边、没内边距），不是 DTK 的。
                        // 子项里 `hovered` 也不在作用域，得写 parent.hovered。
                        D.ToolTip {
                            visible: parent.hovered
                            text: root.snapshotError || "刷新服务列表和运行状态"
                        }
                    }
                }

                D.TextField {
                    implicitHeight: 28
                    Layout.fillWidth: true
                    placeholderText: "搜索服务名"
                    onTextChanged: root.query = text
                    font.pixelSize: 12
                }
            }

            Rectangle {
                anchors.bottom: parent.bottom
                width: parent.width
                height: 1
                color: theme.border
            }
        }

        Label {
            Layout.fillWidth: true
            Layout.margins: 8
            visible: root.snapshotError !== ""
            text: "无法刷新服务状态"
            color: theme.error
            font.pixelSize: 11
            wrapMode: Text.Wrap
        }

        ListView {
            id: list
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            model: root.filtered
            D.ScrollBar.vertical: D.ScrollBar {}
            reuseItems: true

            delegate: D.ItemDelegate {
                id: row
                required property var modelData
                width: list.width
                height: 30

                readonly property bool isUnique: modelData.startsWith(":")
                readonly property bool isBus: modelData === "org.freedesktop.DBus"
                readonly property bool current: tree.service === modelData
                readonly property var running: root.snapshotError === ""
                                               ? root.runningByName[modelData] : undefined
                readonly property color statusColor: running === true ? theme.ok
                                                     : running === false ? theme.warn : theme.textDim
                readonly property string statusDescription: running === false ? "未运行，可按需启动"
                                                           : running === true ? "运行中（已注册到总线）"
                                                           : "运行状态未知"

                Accessible.name: modelData + "，" + statusDescription

                D.ToolTip {
                    visible: row.hovered
                    delay: 650
                    text: row.modelData + "\n" + row.statusDescription
                }

                highlighted: current
                background: Rectangle {
                    color: row.current ? theme.selected
                                       : (row.hovered ? theme.hover : "transparent")
                }

                onClicked: root.serviceActivated(row.modelData)

                TapHandler {
                    acceptedButtons: Qt.RightButton
                    onTapped: {
                        serviceMenu.target = row.modelData
                        serviceMenu.popup()
                    }
                }

                contentItem: RowLayout {
                    spacing: 6
                    Label {
                        Layout.fillWidth: true
                        text: row.modelData
                        color: row.isUnique ? theme.textDim : theme.text
                        font.family: "monospace"
                        font.pixelSize: 12
                        elide: Text.ElideMiddle
                    }
                    Rectangle {
                        implicitWidth: badge.implicitWidth + 8
                        implicitHeight: 15
                        radius: 2
                        color: row.isBus ? theme.accentSoft : theme.surfaceAlt
                        Label {
                            id: badge
                            anchors.centerIn: parent
                            text: row.isBus ? "总线" : (row.isUnique ? "唯一" : "已知")
                            color: row.isBus ? theme.accent : theme.textDim
                            font.pixelSize: 9
                        }
                    }
                    Rectangle {
                        implicitWidth: 7
                        implicitHeight: 7
                        radius: width / 2
                        color: row.running === true ? row.statusColor : "transparent"
                        border.color: row.statusColor
                        border.width: 1
                    }
                }
            }
        }
    }

    // 服务切换时（比如点了消息里的 sender）滚到它那里去
    Connections {
        target: tree
        function onServiceChanged() { root.scrollToService() }
    }

    D.Menu {
        id: serviceMenu
        property string target: ""

        D.MenuItem {
            text: "打开这个服务"
            onTriggered: root.serviceActivated(serviceMenu.target)
        }
        D.MenuItem {
            text: "加入过滤条件（该服务的消息）"
            onTriggered: {
                if (typeof K !== "undefined")
                    msgFilter.addQuery("svc:" + serviceMenu.target)
                else
                    msgFilter.addQuery("svc:" + serviceMenu.target)
            }
        }
        D.MenuSeparator {}
        D.MenuItem {
            text: "复制服务名"
            onTriggered: clip.put(serviceMenu.target)
        }
    }

    Clip { id: clip }
}
