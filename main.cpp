#include <windows.h>
#include <ole2.h>
#include <UIAutomation.h>
#include <QAbstractNativeEventFilter>
#include <QAccessibleWidget>
#include <QApplication>
#include <QInputMethod>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QKeyEvent>
#include <QLineEdit>
#include <QMainWindow>
#include <QMenu>
#include <QPainter>
#include <QPushButton>
#include <QShortcut>
#include <QStackedWidget>
#include <QTabBar>
#include <QTimer>
#include <QToolBar>
#include <QVBoxLayout>
#include <cstdio>
#include <utility>

enum Node { Host, Document, Heading, Paragraph, Link, Field };
struct Snapshot {
    HWND hwnd;
    RECT rects[6];
    int focus;
    int visible;
};

extern "C" {
void start_provider(int agile);
void publish(int tab, const Snapshot*, const char*, size_t);
LRESULT answer(int tab, HWND, WPARAM, LPARAM);
void forget_page(int tab, HWND);
}

static RECT physical(QWidget* widget, QRect rect)
{
    auto* top = widget->window();
    POINT origin {};
    ClientToScreen(reinterpret_cast<HWND>(top->winId()), &origin);
    auto p = widget->mapTo(top, rect.topLeft());
    auto scale = top->devicePixelRatioF();
    return { origin.x + qRound(p.x() * scale), origin.y + qRound(p.y() * scale),
        origin.x + qRound((p.x() + rect.width()) * scale), origin.y + qRound((p.y() + rect.height()) * scale) };
}

static QJsonArray box(RECT r)
{
    return { int(r.left), int(r.top), int(r.right), int(r.bottom) };
}

static LRESULT CALLBACK pageProc(HWND hwnd, UINT message, WPARAM w, LPARAM l)
{
    if (message == WM_NCCREATE) {
        auto* create = reinterpret_cast<CREATESTRUCT*>(l);
        SetWindowLongPtr(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(create->lpCreateParams));
    }
    if (message == WM_GETOBJECT && LONG(l) == UiaRootObjectId)
        return answer(int(GetWindowLongPtr(hwnd, GWLP_USERDATA)), hwnd, w, l);
    if (message == WM_NCHITTEST)
        return HTTRANSPARENT;
    return DefWindowProc(hwnd, message, w, l);
}

class Page : public QWidget {
public:
    explicit Page(int id)
        : tab(id)
    {
        setFocusPolicy(Qt::StrongFocus);
        setAttribute(Qt::WA_InputMethodEnabled);
    }

    void attach(const QString& mode)
    {
        if (mode == "qt-window") {
            setAttribute(Qt::WA_DontCreateNativeAncestors);
            setAttribute(Qt::WA_NativeWindow);
            hwnd = reinterpret_cast<HWND>(winId());
        } else if (mode == "own-window") {
            own = true;
            hwnd = CreateWindowExW(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE, L"PageSurface", L"",
                WS_CHILD, 0, 0, 1, 1, reinterpret_cast<HWND>(window()->winId()), nullptr,
                GetModuleHandle(nullptr), reinterpret_cast<void*>(INT_PTR(tab)));
            if (!hwnd || !SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA))
                qFatal("Child window failed: %lu", GetLastError());
        }
    }

    ~Page() override
    {
        if (auto handle = std::exchange(hwnd, nullptr)) {
            forget_page(tab, handle);
            if (own)
                DestroyWindow(handle);
        }
    }

    QRect bounds(int node) const
    {
        int y = 24 - scroll;
        switch (node) {
        case Heading: return { 22, y, 224, 38 };
        case Paragraph: return { 22, y + 52, 410, 30 };
        case Link: return { 22 + fontMetrics().horizontalAdvance("Read "), y + 52, fontMetrics().horizontalAdvance("seeds"), 30 };
        case Field: return { 22, y + 112, 188, 36 };
        default: return rect();
        }
    }

    Snapshot sync()
    {
        Snapshot s { hwnd, {}, hasFocus() ? active : 0, isVisible() };
        for (int i = Host; i <= Field; ++i)
            s.rects[i] = physical(this, bounds(i));
        if (hwnd) {
            auto r = s.rects[Host];
            if (own && (!EqualRect(&r, &lastRect) || s.visible != lastVisible)) {
                lastRect = r;
                lastVisible = s.visible;
                POINT p { r.left, r.top };
                ScreenToClient(reinterpret_cast<HWND>(window()->winId()), &p);
                SetWindowPos(hwnd, HWND_TOP, p.x, p.y, r.right - r.left, r.bottom - r.top,
                    SWP_NOACTIVATE | (isVisible() ? SWP_SHOWWINDOW : SWP_HIDEWINDOW));
            }
            auto bytes = value.toUtf8();
            publish(tab, &s, bytes.constData(), bytes.size());
        }
        return s;
    }

    void selectNode(int node)
    {
        active = node == Field ? Field : Link;
        setFocus();
        changed();
    }

    void changed()
    {
        update();
        QGuiApplication::inputMethod()->update(Qt::ImQueryInput);
        sync();
    }

    int tab;
    HWND hwnd {};
    bool own {};
    int active = Link;
    int scroll = 0;
    int clicks = 0;
    QString value;
    QString preedit;

private:
    RECT lastRect {};
    int lastVisible = -1;

    void paintEvent(QPaintEvent*) override
    {
        QPainter p(this);
        p.fillRect(rect(), Qt::white);
        p.setPen(Qt::black);
        auto title = font();
        title.setBold(true);
        title.setPixelSize(24);
        p.setFont(title);
        p.drawText(bounds(Heading), Qt::AlignVCenter, "Garden");
        p.setFont(font());
        auto para = bounds(Paragraph);
        auto link = bounds(Link);
        p.drawText(para, Qt::AlignVCenter, "Read ");
        p.drawText(para.adjusted(link.right() + 1 - para.left(), 0, 0, 0), Qt::AlignVCenter, " before planting.");
        p.setPen(Qt::blue);
        p.drawText(link, Qt::AlignVCenter, "seeds");
        p.drawLine(link.bottomLeft(), link.bottomRight());
        p.setPen(Qt::darkGray);
        p.drawRect(bounds(Field).adjusted(0, 0, -1, -1));
        p.drawText(bounds(Field).adjusted(6, 0, -6, 0), Qt::AlignVCenter, value + preedit);
        if (hasFocus()) {
            p.setPen(Qt::blue);
            p.drawRect(bounds(active).adjusted(-2, -2, 1, 1));
            if (active == Field)
                p.fillRect(inputMethodQuery(Qt::ImCursorRectangle).toRect(), Qt::black);
        }
    }

    bool focusNextPrevChild(bool next) override
    {
        if (hasFocus() && ((next && active == Link) || (!next && active == Field))) {
            selectNode(next ? Field : Link);
            return true;
        }
        return QWidget::focusNextPrevChild(next);
    }

    void focusInEvent(QFocusEvent* e) override
    {
        if (e->reason() == Qt::TabFocusReason)
            active = Link;
        if (e->reason() == Qt::BacktabFocusReason)
            active = Field;
        QWidget::focusInEvent(e);
        // UI Automation asks the window that has the Win32 focus for the focused element.
        if (hwnd && !own)
            ::SetFocus(hwnd);
        changed();
    }

    void focusOutEvent(QFocusEvent* e) override
    {
        QWidget::focusOutEvent(e);
        if (hwnd && !own && ::GetFocus() == hwnd && e->reason() != Qt::PopupFocusReason && e->reason() != Qt::ActiveWindowFocusReason)
            ::SetFocus(reinterpret_cast<HWND>(window()->winId()));
        changed();
    }

    void mousePressEvent(QMouseEvent* e) override
    {
        if (bounds(Link).contains(e->pos())) {
            ++clicks;
            selectNode(Link);
        } else if (bounds(Field).contains(e->pos())) {
            selectNode(Field);
        }
    }

    void wheelEvent(QWheelEvent* e) override
    {
        scroll = qBound(0, scroll - e->angleDelta().y() / 10, 20);
        changed();
    }

    void keyPressEvent(QKeyEvent* e) override
    {
        if (active == Link && e->key() == Qt::Key_Return)
            ++clicks;
        else if (active == Field && e->key() == Qt::Key_Backspace)
            value.chop(1);
        else if (active == Field && !e->text().isEmpty() && e->text().front().isPrint())
            value += e->text();
        else
            return QWidget::keyPressEvent(e);
        changed();
    }

    void inputMethodEvent(QInputMethodEvent* e) override
    {
        if (active != Field)
            return e->ignore();
        preedit = e->preeditString();
        value += e->commitString();
        changed();
    }

    QVariant inputMethodQuery(Qt::InputMethodQuery query) const override
    {
        switch (query) {
        case Qt::ImEnabled: return active == Field;
        case Qt::ImSurroundingText: return value;
        case Qt::ImAnchorPosition:
        case Qt::ImCursorPosition: return int(value.size());
        case Qt::ImCursorRectangle:
            return QRect(bounds(Field).topLeft() + QPoint(6 + fontMetrics().horizontalAdvance(value + preedit), 6), QSize(1, 24));
        default: return QWidget::inputMethodQuery(query);
        }
    }
};

static Page* pages[2] {};

extern "C" void queue_action(int tab, int node, int op, const char* data, size_t size)
{
    QMetaObject::invokeMethod(qApp, [=, text = QString::fromUtf8(data, qsizetype(size))] {
        if (auto* page = pages[tab]) {
            if (op == 0)
                page->selectNode(node);
            else if (op == 1)
                ++page->clicks;
            else
                page->value = text;
            page->changed();
        }
    }, Qt::QueuedConnection);
}

class PageFilter : public QAbstractNativeEventFilter {
    bool nativeEventFilter(const QByteArray&, void* event, qintptr* result) override
    {
        auto* msg = static_cast<MSG*>(event);
        if (msg->message != WM_GETOBJECT || LONG(msg->lParam) != UiaRootObjectId)
            return false;
        for (auto* page : pages) {
            if (page && !page->own && page->hwnd && page->hwnd == msg->hwnd) {
                *result = answer(page->tab, msg->hwnd, msg->wParam, msg->lParam);
                return true;
            }
        }
        return false;
    }
};

class PageShell : public QAccessibleWidget {
public:
    explicit PageShell(Page* page) : QAccessibleWidget(page, QAccessible::Pane) { }
    QAccessibleInterface* focusChild() const override { return nullptr; }
    QAccessibleInterface* childAt(int, int) const override { return nullptr; }
    int childCount() const override { return 0; }
    QAccessibleInterface* child(int) const override { return nullptr; }
    QAccessible::State state() const override
    {
        auto state = QAccessibleWidget::state();
        state.focused = state.focusable = false;
        return state;
    }
};

// UI Automation finds the page through its window, so Qt mustn't list the page a second time.
class StackShell : public QAccessibleWidget {
public:
    explicit StackShell(QWidget* stack) : QAccessibleWidget(stack, QAccessible::Pane) { }
    int childCount() const override { return 0; }
    QAccessibleInterface* child(int) const override { return nullptr; }
    QAccessibleInterface* childAt(int, int) const override { return nullptr; }
    int indexOfChild(const QAccessibleInterface*) const override { return -1; }
};

// This filters widget updates only. On entry the HWND also receives Win32 focus, and UIA reports another event
// for the Qt pane even with every widget update filtered out.
static void forwardUpdate(QAccessibleEvent* event)
{
    if (dynamic_cast<Page*>(event->object()))
        return;
    auto handler = QAccessible::installUpdateHandler(nullptr);
    QAccessible::updateAccessibility(event);
    QAccessible::installUpdateHandler(handler);
}

int main(int argc, char** argv)
{
    QApplication app(argc, argv);
    auto mode = app.arguments().value(1);
    PageFilter filter;
    if (mode != "qt-only") {
        start_provider(app.arguments().contains("--agile"));
        QAccessible::installFactory([](const QString&, QObject* obj) -> QAccessibleInterface* {
            if (auto* page = dynamic_cast<Page*>(obj))
                return new PageShell(page);
            if (auto* stack = qobject_cast<QStackedWidget*>(obj))
                return new StackShell(stack);
            return nullptr;
        });
        QAccessible::installUpdateHandler(forwardUpdate);
        if (mode == "qt-window")
            app.installNativeEventFilter(&filter);
        else {
            WNDCLASSW wc {};
            wc.lpfnWndProc = pageProc;
            wc.lpszClassName = L"PageSurface";
            wc.hInstance = GetModuleHandle(nullptr);
            if (!RegisterClassW(&wc))
                qFatal("Registration failed: %lu", GetLastError());
        }
    }

    QMainWindow window;
    window.setWindowTitle("Page trial " + mode);
    auto* bar = window.addToolBar("Tools");
    bar->setMovable(false);
    bar->setAccessibleName("Tools");
    auto* back = new QPushButton("Back");
    auto* menu = new QPushButton("Menu");
    auto* address = new QLineEdit;
    address->setAccessibleName("Address");
    bar->addWidget(back);
    bar->addWidget(menu);
    bar->addWidget(address);
    auto* body = new QWidget;
    window.setCentralWidget(body);
    auto* layout = new QVBoxLayout(body);
    layout->setContentsMargins(0, 0, 0, 0);
    layout->setSpacing(0);
    auto* tabs = new QTabBar;
    tabs->setFocusPolicy(Qt::NoFocus);
    layout->addWidget(tabs);
    auto* stack = new QStackedWidget;
    layout->addWidget(stack);
    for (int i = 0; i < 2; ++i) {
        tabs->addTab(i ? "Two" : "One");
        pages[i] = new Page(i);
        stack->addWidget(pages[i]);
    }
    QWidget::setTabOrder(address, pages[0]);
    QWidget::setTabOrder(pages[0], pages[1]);
    auto current = [&] { return static_cast<Page*>(stack->currentWidget()); };
    QObject::connect(tabs, &QTabBar::currentChanged, stack, &QStackedWidget::setCurrentIndex);
    QObject::connect(new QShortcut(Qt::Key_F6, &window), &QShortcut::activated, [&] {
        if (current()->hasFocus())
            address->setFocus();
        else
            current()->selectNode(Link);
    });
    QObject::connect(new QShortcut(QKeySequence("Ctrl+W"), &window), &QShortcut::activated, [&] {
        if (tabs->count() == 2) {
            int index = tabs->currentIndex();
            auto* page = current();
            pages[page->tab] = nullptr;
            stack->removeWidget(page);
            tabs->removeTab(index);
            delete page;
        }
    });
    QObject::connect(new QShortcut(QKeySequence("Ctrl+I"), &window), &QShortcut::activated, [] {
        if (auto* target = QApplication::focusWidget()) {
            QInputMethodEvent preedit("a", {});
            QApplication::sendEvent(target, &preedit);
            QInputMethodEvent commit;
            commit.setCommitString(QString(QChar(0x3042)));
            QApplication::sendEvent(target, &commit);
        }
    });
    QMenu popup(&window);
    int chosen = 0;
    popup.addAction("Pick seeds", [&] { ++chosen; });
    QObject::connect(menu, &QPushButton::clicked, [&] { popup.popup(current()->mapToGlobal(QPoint(16, 30))); });
    QObject::connect(back, &QPushButton::clicked, address, &QLineEdit::clear);

    window.resize(480, 344);
    window.move(24, 30);
    auto top = reinterpret_cast<HWND>(window.winId());
    for (auto* page : pages)
        page->attach(mode);
    window.show();
    window.activateWindow();
    back->setFocus();

    QByteArray last;
    QTimer timer;
    QObject::connect(&timer, &QTimer::timeout, [&] {
        for (auto* page : pages)
            if (page && page != current())
                page->sync();
        auto* page = current();
        auto s = page->sync();
        QString focus = s.focus ? (s.focus == Link ? "seeds" : "Notes") : address->hasFocus() ? "Address"
            : back->hasFocus() ? "Back" : menu->hasFocus() ? "Menu" : "-";
        QJsonObject rects;
        auto add = [&](QString name, QWidget* w) { rects[name] = box(physical(w, w->rect())); };
        add("client", &window);
        add("Back", back);
        add("Menu", menu);
        add("Address", address);
        add("tabs", tabs);
        add("Tools", bar);
        for (int i = 0; i < tabs->count(); ++i)
            rects[tabs->tabText(i)] = box(physical(tabs, tabs->tabRect(i)));
        const char* names[] = { "PageHost", "Page", "Garden", "Read seeds before planting.", "seeds", "Notes" };
        for (int i = Host; i <= Field; ++i)
            rects[names[i]] = box(s.rects[i]);
        if (popup.isVisible())
            rects["pick"] = box(physical(&popup, popup.actionGeometry(popup.actions().first())));
        QJsonObject state {
            { "window", qint64(top) }, { "host", qint64(page->hwnd) }, { "dpi", int(GetDpiForWindow(top)) },
            { "scale", window.devicePixelRatioF() }, { "rect", rects }, { "focus", focus }, { "tab", page->tab },
            { "count", tabs->count() }, { "address", address->text() }, { "value", page->value },
            { "clicks", page->clicks }, { "wheel", page->scroll }, { "chosen", chosen }
        };
        auto line = QJsonDocument(state).toJson(QJsonDocument::Compact);
        if (line != last) {
            std::puts(line.constData());
            std::fflush(stdout);
            last = line;
        }
    });
    timer.start(40);
    auto result = app.exec();
    for (auto*& page : pages)
        delete std::exchange(page, nullptr);
    return result;
}
