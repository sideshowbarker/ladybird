/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/LexicalPath.h>
#include <LibCore/Timer.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/InternalURLs.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>

namespace {

NonnullOwnPtr<WebView::HeadlessWebView> create_view()
{
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    return WebView::HeadlessWebView::create(MUST(Gfx::load_system_theme(theme_path.string())), { 800, 600 });
}

// Returns whether the condition held before the timeout.
bool spin_until(Function<bool()> condition, AK::Duration timeout = AK::Duration::from_seconds(10))
{
    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(timeout, [&] { timed_out = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return timed_out || condition(); });
    return condition();
}

class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    using Test::HeadlessApplication::HeadlessApplication;

    virtual Optional<WebView::ViewImplementation&> open_blank_new_tab(Web::HTML::ActivateTab, WebView::ViewImplementation const*, MayBePrivate) const override
    {
        opened_tabs.append(create_view());
        return *opened_tabs.last();
    }

    mutable Vector<NonnullOwnPtr<WebView::HeadlessWebView>> opened_tabs;
};

bool any_view_shows_a_browser_page()
{
    bool found = false;
    WebView::ViewImplementation::for_each_view([&](WebView::ViewImplementation& view) {
        view.traversable().for_each_in_inclusive_subtree([&](WebView::CanonicalNavigable const& navigable) {
            found |= URL::is_webui_url(navigable.active_document_url());
            return found ? IterationDecision::Break : IterationDecision::Continue;
        });
        return found ? IterationDecision::Break : IterationDecision::Continue;
    });
    return found;
}

void load(WebView::ViewImplementation& view, URL::URL const& url)
{
    view.load_from_browser_ui(url);
    EXPECT(spin_until([&] { return view.url() == url && view.title() == "ready"sv; }));
}

}

TEST_CASE(web_page_cannot_open_a_browser_page)
{
    Test::HeadlessTestEnvironment environment { "TestBrowserPageNavigation"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    Test::PageServer server { [](StringView path) -> Test::PageResponse {
        if (path == "/redirect"sv)
            return { .status = "302 Found"sv, .headers = "Location: about:version\r\n"sv };
        return { .body = "<!DOCTYPE html><title>ready</title><body>"sv };
    } };
    auto view = create_view();
    size_t pages_loaded = 0;

    for (auto script : {
             "location.href = 'about:version'"sv,
             "location.replace('about:version#fragment')"sv,
             "location.href = '/redirect'"sv,
             "document.body.innerHTML = '<a href=about:version>'; document.querySelector('a').click()"sv,
             "document.body.innerHTML = '<a href=about:version target=_blank>'; document.querySelector('a').click()"sv,
             "document.body.innerHTML = '<form action=about:version>'; document.querySelector('form').submit()"sv,
             "document.head.innerHTML += '<meta http-equiv=refresh content=\"0;url=about:version\">'"sv,
             "document.body.innerHTML = '<iframe src=about:version>'"sv,
             "document.body.innerHTML = '<iframe name=frame>'; open('about:version', 'frame')"sv,
             "document.body.innerHTML = '<iframe>'; frames[0].location = 'about:version'"sv,
             "document.body.innerHTML = '<iframe srcdoc=\"<script>top.location = `about:version`</script>\">'"sv,
             "open('about:version')"sv,
         }) {
        load(*view, server.url("127.0.0.1"sv, ByteString::formatted("/?{}", ++pages_loaded)));
        view->run_javascript(MUST(String::from_utf8(script)));
        if (spin_until(any_view_shows_a_browser_page, AK::Duration::from_milliseconds(700)))
            FAIL(ByteString::formatted("Opened a page of the browser: {}", script));
    }
}

TEST_CASE(browser_page_opens_another)
{
    Test::HeadlessTestEnvironment environment { "TestBrowserPageNavigation"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto view = create_view();

    view->load_from_browser_ui(URL::about_version());
    EXPECT(spin_until([&] { return view->url() == URL::about_version() && !view->title().is_empty(); }));
    view->run_javascript("location.href = 'about:licenses'"_string);
    EXPECT(spin_until([&] { return view->url() == URL::about_licenses(); }));

    view->load_html("<!DOCTYPE html><title>error</title><a href=about:version>"sv);
    EXPECT(spin_until([&] { return view->title() == "error"sv; }));
    view->load_from_browser_ui(URL::about_licenses());
    EXPECT(spin_until([&] { return view->url() == URL::about_licenses(); }));
    view->load_html("<!DOCTYPE html><title>another error</title>"sv);
    EXPECT(spin_until([&] { return view->title() == "another error"sv; }));
    view->traverse_the_history_by_delta(-2);
    EXPECT(spin_until([&] { return view->title() == "error"sv && !view->is_loading(); }));
    view->run_javascript("document.querySelector('a').click()"_string);
    EXPECT(spin_until([&] { return view->url() == URL::about_version(); }));
}

TEST_CASE(source_of_a_page_cannot_open_a_browser_page)
{
    Test::HeadlessTestEnvironment environment { "TestBrowserPageNavigation"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    Test::PageServer server { [](StringView) -> Test::PageResponse { return { .body = "<!DOCTYPE html><title>ready</title><a href=about:version>"sv }; } };
    auto view = create_view();

    load(*view, server.url("127.0.0.1"sv, "/"sv));
    view->get_source();
    EXPECT(spin_until([&] { return !app->opened_tabs.is_empty() && app->opened_tabs.first()->url() == URL::about_srcdoc(); }));
    auto& source_tab = *app->opened_tabs.first();
    source_tab.run_javascript("location.href = 'about:version'"_string);
    EXPECT(!spin_until(any_view_shows_a_browser_page, AK::Duration::from_milliseconds(700)));
}
