#include "objecttree.h"

#include "bridge.h"

#include <algorithm>

namespace {

constexpr int kExpandAllCap = 4000;   // 全展开的节点上限，防止被巨型服务拖死

QString nodeId(const QString &path)
{
    return QStringLiteral("p:") + path;
}
QString ifaceId(const QString &path, const QString &iface)
{
    return QStringLiteral("i:") + path + QLatin1Char('|') + iface;
}
QString memberId(const QString &path, const QString &iface, const QString &kind,
                 const QString &member)
{
    return QStringLiteral("m:") + path + QLatin1Char('|') + iface + QLatin1Char('|')
           + kind + QLatin1Char('|') + member;
}

} // namespace

ObjectTree::ObjectTree(Bridge *bridge, QObject *parent)
    : QObject(parent)
    , m_bridge(bridge)
{
    connect(bridge, &Bridge::inspectionFinished, this, &ObjectTree::inspectionFinished);
}

QString ObjectTree::joinPath(const QString &base, const QString &child)
{
    if (base.endsWith(QLatin1Char('/')))
        return base + child;
    return base + QLatin1Char('/') + child;
}

/// 服务名 → 约定的对象路径：org.deepin.dde.Timedate1 → /org/deepin/dde/Timedate1
QString ObjectTree::pathForDest(const QString &dest)
{
    if (dest.isEmpty() || dest.startsWith(QLatin1Char(':')))
        return QString(); // 唯一名没有对应的对象路径
    QString p = dest;
    p.replace(QLatin1Char('.'), QLatin1Char('/'));
    return QLatin1Char('/') + p;
}

/// org.freedesktop.DBus 本身是总线主接口，不算标准噪音；
/// org.freedesktop.DBus.Properties / Introspectable / Peer / Monitoring / Debug.Stats 才是。
bool ObjectTree::isStandardIface(const QString &name)
{
    return name.startsWith(QLatin1String("org.freedesktop.DBus."));
}

void ObjectTree::setHideStandard(bool v)
{
    if (m_hideStandard == v)
        return;
    m_hideStandard = v;
    emit hideStandardChanged();
    buildRows();
}

bool ObjectTree::visible(const Node *n) const
{
    if (!n)
        return false;
    if (m_hideStandard && n->standard)
        return false;
    return true;
}

void ObjectTree::locateService()
{
    m_focusId.clear();
    Node *target = node(nodeId(pathForDest(m_dest)));
    if (!target)
        return;
    m_focusId = target->id;
    target->expanded = true;
    QString ancestor = target->path;
    while (ancestor != QLatin1String("/")) {
        ancestor.truncate(qMax<qsizetype>(1, ancestor.lastIndexOf(QLatin1Char('/'))));
        node(nodeId(ancestor))->expanded = true;
    }
    if (Node *iface = node(ifaceId(target->path, m_dest)))
        iface->expanded = true;
    buildRows();
}

void ObjectTree::setFilter(const QString &f)
{
    if (m_filter == f)
        return;
    m_filter = f;
    emit filterChanged();
    buildRows();
}

void ObjectTree::setService(const QString &bus, const QString &dest)
{
    if (m_bus == bus && m_dest == dest)
        return;
    m_bus = bus;
    m_dest = dest;
    refresh();
}

void ObjectTree::refresh()
{
    m_error.clear();
    m_focusId.clear();
    m_ready = m_dest.isEmpty();
    m_serviceInfo.clear();
    m_infoRequest = m_pathRequest = 0;
    m_pendingPaths.clear();
    m_nextPath = 0;

    qDeleteAll(m_nodes);
    m_nodes.clear();
    m_roots.clear();

    emit serviceChanged();
    emit serviceInfoChanged();
    buildRows();
    if (!m_dest.isEmpty())
        m_infoRequest = m_bridge->inspect(m_bus, m_dest);
}

void ObjectTree::inspectionFinished(quint64 id, const QVariantMap &result)
{
    if (id == m_infoRequest) {
        m_infoRequest = 0;
        m_serviceInfo = result;
        emit serviceInfoChanged();
        if (result.value(QStringLiteral("owner")).toString().isEmpty()) {
            m_error = result.value(QStringLiteral("error")).toString();
            finishScan();
        } else {
            m_pendingPaths.append(QStringLiteral("/"));
            inspectNext();
        }
    } else if (id == m_pathRequest) {
        m_pathRequest = 0;
        const QString path = m_pendingPaths.at(m_nextPath - 1);
        Node *n = addPath(path);
        if (!n->loaded) {
            n->loaded = true;
            n->error = result.value(QStringLiteral("error")).toString();
            addItems(n, result.value(QStringLiteral("items")).toList());
        }
        inspectNext();
    }
}

void ObjectTree::inspectNext()
{
    while (m_nextPath < m_pendingPaths.size()) {
        const QString &path = m_pendingPaths.at(m_nextPath++);
        if (const Node *n = node(nodeId(path)); n && n->loaded)
            continue;
        m_pathRequest = m_bridge->inspect(
            m_bus, m_serviceInfo.value(QStringLiteral("owner")).toString(), path);
        return;
    }
    finishScan();
}

void ObjectTree::finishScan()
{
    m_pendingPaths.clear();
    for (Node *n : std::as_const(m_nodes)) {
        std::sort(n->children.begin(), n->children.end(), [](const QString &a, const QString &b) {
            const bool aPath = a.startsWith(QLatin1String("p:"));
            const bool bPath = b.startsWith(QLatin1String("p:"));
            return aPath != bPath ? aPath : a < b;
        });
        n->expanded = n->kind == QLatin1String("path") && !n->children.isEmpty()
                      && n->children.back().startsWith(QLatin1String("p:"));
    }
    if (Node *root = node(nodeId(QStringLiteral("/")))) {
        root->expanded = true;
        m_error = root->error;
        if (root->children.isEmpty())
            m_roots.clear();
    }
    m_ready = true;
    if (node(nodeId(pathForDest(m_dest))))
        locateService();
    else
        buildRows();
}

ObjectTree::Node *ObjectTree::addPath(const QString &path)
{
    const QString id = nodeId(path);
    if (Node *existing = node(id))
        return existing;
    auto *n = new Node;
    n->id = id;
    n->kind = QStringLiteral("path");
    n->path = path;
    const qsizetype slash = path.lastIndexOf(QLatin1Char('/'));
    n->name = path == QLatin1String("/") ? path : path.mid(slash + 1);
    m_nodes.insert(id, n);
    if (path == QLatin1String("/"))
        m_roots.append(id);
    else
        addPath(path.left(qMax<qsizetype>(1, slash)))->children.append(id);
    return n;
}

void ObjectTree::toggle(const QString &id)
{
    Node *n = node(id);
    if (!n)
        return;
    n->expanded = !n->expanded;
    buildRows();
}

void ObjectTree::addItems(Node *n, const QVariantList &items)
{
    for (const QVariant &iv : items) {
        const QVariantMap im = iv.toMap();
        const QString kind = im.value(QStringLiteral("kind")).toString();
        const QString name = im.value(QStringLiteral("name")).toString();

        if (kind == QLatin1String("node")) {
            if (name.isEmpty())
                continue;
            const QString base = joinPath(n->path, QString());
            const QString path = name.startsWith(QLatin1Char('/')) ? name : base + name;
            if (!path.startsWith(base) || path.size() == base.size() || path.endsWith(QLatin1Char('/'))
                || path.contains(QLatin1String("//")) || path.count(QLatin1Char('/')) > 128)
                continue;
            Node *child = addPath(path);
            if (child->loaded)
                continue;
            const QVariantList nested = im.value(QStringLiteral("items")).toList();
            if (nested.isEmpty()) {
                m_pendingPaths.append(path);
            } else {
                child->loaded = true;
                addItems(child, nested);
            }
        } else if (kind == QLatin1String("interface")) {
            auto *iface = new Node;
            iface->id = ifaceId(n->path, name);
            iface->kind = QStringLiteral("interface");
            iface->name = name;
            iface->iface = name;
            iface->path = n->path;
            iface->annotations = im.value(QStringLiteral("annotations")).toMap();
            iface->standard = isStandardIface(name);
            iface->loaded = true;
            if (m_nodes.contains(iface->id)) {
                delete iface;
                continue;
            }
            m_nodes.insert(iface->id, iface);

            auto addMembers = [&](const QVariantList &list, const QString &mkind) {
                for (const QVariant &mv : list) {
                    const QVariantMap mm = mv.toMap();
                    auto *m = new Node;
                    m->id = memberId(n->path, name, mkind,
                                     mm.value(QStringLiteral("name")).toString());
                    m->kind = mkind;
                    m->name = mm.value(QStringLiteral("name")).toString();
                    m->path = n->path;
                    m->iface = name;
                    m->member = m->name;
                    // 参数直接写进签名括号里，用另一个颜色标出来，
                    // 这样不用展开也能看清签名；参数子节点就不再生成了。
                    const QVariantList args = mm.value(QStringLiteral("args")).toList();
                    QStringList inParts;
                    QStringList outParts;
                    for (const QVariant &av : args) {
                        const QVariantMap am = av.toMap();
                        const QString an = am.value(QStringLiteral("name")).toString();
                        const QString at = am.value(QStringLiteral("type")).toString();
                        const QString piece = an.isEmpty()
                                                  ? at
                                                  : (an + QStringLiteral(": ") + at);
                        if (am.value(QStringLiteral("direction")).toString()
                            == QLatin1String("out"))
                            outParts << piece;
                        else
                            inParts << piece;
                    }

                    if (mkind == QLatin1String("property")) {
                        const QString type = mm.value(QStringLiteral("type")).toString();
                        const QString access = mm.value(QStringLiteral("access")).toString();
                        m->access = access;
                        m->argType = type;
                        m->detail = type + QStringLiteral("  [") + access + QLatin1Char(']');
                    } else {
                        m->inSig = mm.value(QStringLiteral("inSig")).toString();
                        m->outSig = mm.value(QStringLiteral("outSig")).toString();
                        m->argText = inParts.isEmpty()
                                         ? QString()
                                         : QStringLiteral("(") + inParts.join(QStringLiteral(", "))
                                               + QStringLiteral(")");
                        m->retText = (mkind == QLatin1String("method") && !outParts.isEmpty())
                                         ? QStringLiteral("→ (")
                                               + outParts.join(QStringLiteral(", "))
                                               + QStringLiteral(")")
                                         : QString();
                    }

                    iface->children.append(m->id);
                    m_nodes.insert(m->id, m);
                }
            };
            addMembers(im.value(QStringLiteral("methods")).toList(), QStringLiteral("method"));
            addMembers(im.value(QStringLiteral("signals")).toList(), QStringLiteral("signal"));
            addMembers(im.value(QStringLiteral("properties")).toList(), QStringLiteral("property"));

            n->children.append(iface->id);
        }
    }
}

void ObjectTree::buildRows()
{
    QVariantList out;
    for (const QString &id : std::as_const(m_roots)) {
        const Node *n = node(id);
        if (n)
            collect(n, 0, out);
    }
    m_rows = out;
    emit rowsChanged();
}

bool ObjectTree::collect(const Node *n, int depth, QVariantList &out) const
{
    if (!n || !visible(n))
        return false;

    const bool filtering = !m_filter.isEmpty();
    if (!filtering) {
        out.append(rowOf(n, depth));
        if (n->expanded) {
            for (const QString &cid : n->children) {
                const Node *c = node(cid);
                if (c)
                    collect(c, depth + 1, out);
            }
        }
        return true;
    }

    // 过滤模式：命中自身或任一后代才显示，并自动展开沿途
    const bool selfMatch =
        n->name.contains(m_filter, Qt::CaseInsensitive)
        || n->detail.contains(m_filter, Qt::CaseInsensitive)
        || n->iface.contains(m_filter, Qt::CaseInsensitive);

    QVariantList childRows;
    bool childMatch = false;
    for (const QString &cid : n->children) {
        const Node *c = node(cid);
        if (!c)
            continue;
        if (collect(c, depth + 1, childRows))
            childMatch = true;
    }

    if (selfMatch || childMatch) {
        out.append(rowOf(n, depth));
        out += childRows;
        return true;
    }
    return false;
}

QVariantMap ObjectTree::rowOf(const Node *n, int depth) const
{
    return QVariantMap{
        { QStringLiteral("id"), n->id },
        { QStringLiteral("kind"), n->kind },
        { QStringLiteral("name"), n->name },
        { QStringLiteral("error"), n->error },
        { QStringLiteral("detail"), n->detail },
        { QStringLiteral("path"), n->path },
        { QStringLiteral("iface"), n->iface },
        { QStringLiteral("member"), n->member },
        { QStringLiteral("annotations"), n->annotations },
        { QStringLiteral("argType"), n->argType },
        { QStringLiteral("argText"), n->argText },
        { QStringLiteral("retText"), n->retText },
        { QStringLiteral("access"), n->access },
        { QStringLiteral("inSig"), n->inSig },
        { QStringLiteral("outSig"), n->outSig },
        { QStringLiteral("depth"), depth },
        { QStringLiteral("hasChildren"), !n->children.isEmpty() },
        { QStringLiteral("expanded"), n->expanded },
        { QStringLiteral("bus"), m_bus },
        { QStringLiteral("dest"), m_dest },
    };
}

QVariantMap ObjectTree::nodeById(const QString &id) const
{
    const Node *n = node(id);
    if (!n)
        return {};
    return rowOf(n, 0);
}

void ObjectTree::expandAll()
{
    QList<QString> queue = m_roots;
    int guard = 0;
    while (!queue.isEmpty() && guard < kExpandAllCap) {
        const QString id = queue.takeFirst();
        Node *n = node(id);
        if (!n)
            continue;
        n->expanded = true;
        ++guard;
        for (const QString &cid : std::as_const(n->children)) {
            Node *c = node(cid);
            if (c && !c->children.isEmpty())
                queue.append(cid);
        }
    }
    buildRows();
}

void ObjectTree::collapseAll()
{
    for (Node *n : std::as_const(m_nodes)) {
        if (n->id != nodeId(QStringLiteral("/")))
            n->expanded = false;
    }
    buildRows();
}
