/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/RefCounted.h>
#include <AK/ScopeGuard.h>
#include <LibGC/CellAllocator.h>
#include <LibGC/Root.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/AbstractOperations.h>
#include <LibJS/Runtime/Array.h>
#include <LibJS/Runtime/Error.h>
#include <LibJS/Runtime/JSONObject.h>
#include <LibJS/Runtime/NativeFunction.h>
#include <LibJS/Runtime/Object.h>
#include <LibJS/Runtime/Promise.h>
#include <LibJS/Runtime/PromiseCapability.h>
#include <LibJS/Runtime/Realm.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Extensions/API/Event.h>
#include <LibWeb/Extensions/API/Storage.h>
#include <LibWeb/Extensions/ExtensionSet.h>
#include <LibWeb/Extensions/MessageRouter.h>
#include <LibWeb/Extensions/MessagingContext.h>
#include <LibWeb/HTML/Scripting/ExceptionReporter.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebIDL/Promise.h>

namespace Web::Extensions {

// Collects the reply to one dispatched message across every listener it was delivered to: the first listener to
// answer, by calling sendResponse or by resolving a promise it returned, decides the reply; once every listener
// has declined (returned without keeping the channel open, or had its promise reject), the reply is empty.
class ReplyCollector final : public GC::Cell {
    GC_CELL(ReplyCollector, GC::Cell);
    GC_DECLARE_ALLOCATOR(ReplyCollector);

public:
    void cancel()
    {
        if (m_done)
            return;
        m_done = true;
        m_page->client().page_did_reply_to_extension_runtime_message(m_dispatch_id, {});
        MessageRouter::the().finished_dispatch(m_dispatch_id);
    }

    void expect_answer() { ++m_outstanding; }

    void reply(JS::Realm& realm, JS::Value value)
    {
        if (m_done)
            return;
        m_done = true;
        auto json = JS::JSONObject::stringify_impl(realm.vm(), value, JS::js_undefined(), JS::js_undefined());
        Optional<String> reply_json;
        // A reply that can't be serialized counts as none.
        if (!json.is_error() && json.value().has_value())
            reply_json = json.value()->to_utf8();
        m_page->client().page_did_reply_to_extension_runtime_message(m_dispatch_id, reply_json.has_value() ? MessageResult { MessageResult::Reply { *reply_json } } : MessageResult {});
        MessageRouter::the().finished_dispatch(m_dispatch_id);
    }

    void decline()
    {
        if (m_done)
            return;
        VERIFY(m_outstanding > 0);
        if (--m_outstanding > 0)
            return;
        cancel();
    }

private:
    ReplyCollector(Page& page, u64 dispatch_id)
        : m_page(page)
        , m_dispatch_id(dispatch_id)
    {
    }

    virtual void visit_edges(Visitor& visitor) override
    {
        Base::visit_edges(visitor);
        visitor.visit(m_page);
    }

    GC::Ref<Page> m_page;
    u64 m_dispatch_id { 0 };
    size_t m_outstanding { 0 };
    bool m_done { false };
};

GC_DEFINE_ALLOCATOR(ReplyCollector);

void MessageRouter::finished_dispatch(u64 dispatch_id)
{
    m_pending_dispatches.remove(dispatch_id);
}

MessageRouter::MessageRouter()
{
    ExtensionSet::the().on_changed = [this] { reconcile_contexts(); };
}

void MessageRouter::reconcile_contexts()
{
    GC::RootVector<GC::Ref<MessagingContext>> contexts;
    for (auto context : m_contexts)
        contexts.append(*context);
    for (auto context : contexts) {
        auto const* descriptor = ExtensionSet::the().find(context->extension_id());
        if (descriptor && *descriptor != context->descriptor() && descriptor->differs_only_at_runtime(context->descriptor()))
            context->set_descriptor(*descriptor);
        else if (!descriptor || *descriptor != context->descriptor())
            context->detach();
    }
}

MessageRouter& MessageRouter::the()
{
    static MessageRouter* router = new MessageRouter;
    return *router;
}

void MessageRouter::register_context(MessagingContext& context)
{
    m_contexts.set(&context);
    m_contexts_by_id.set(context.context_id(), &context);
    auto& page = context.page();
    page.on_extension_storage_reply = [this, &page](u64 request_id, StorageResult const& result) { complete_storage(page, request_id, result); };
    page.on_extension_storage_changed = [this, &page](String const& id, u64 context_id, String const& changes) { dispatch_storage_changed(page, id, context_id, changes); };
    page.on_extension_suspend = [this, &page](String const& id, u64 context_id, bool canceled) { dispatch_suspend(page, id, context_id, canceled); };
    page.on_extension_event = [this, &page](String const& id, u64 context_id, String const& name, String const& arguments) { dispatch_event(page, id, context_id, name, arguments); };
    context.page().client().page_did_create_extension_context(context.extension_id(), context.context_id(), context.document().id(), context.descriptor().revision);
}

void MessageRouter::unregister_context(MessagingContext& context)
{
    if (!m_contexts.remove(&context))
        return;
    m_contexts_by_id.remove(context.context_id());
    if (auto listeners = context.connect_listeners())
        listeners->revoke();
    GC::RootVector<GC::Ref<Port>> ports;
    for (auto const& [id, port] : context.live_ports())
        ports.append(port);
    for (auto port : ports)
        port->disconnect();
    context.revoke_storage_listeners();
    m_pending_storage.remove_all_matching([&](auto, auto const& pending) { return pending.sender.context.ptr() == &context; });
    m_pending_sends.remove_all_matching([&](auto, auto const& pending) { return pending.context.ptr() == &context; });
    Vector<u64> dispatches;
    for (auto const& [id, pending] : m_pending_dispatches) {
        if (pending.context.ptr() == &context)
            dispatches.append(id);
    }
    for (auto id : dispatches) {
        if (auto pending = m_pending_dispatches.take(id); pending.has_value())
            pending->collector->cancel();
    }
    context.page().client().page_did_destroy_extension_context(context.extension_id(), context.context_id());
}

GC::Ref<JS::PromiseCapability> MessageRouter::send(MessagingContext& context, JS::Value message)
{
    auto& realm = context.realm();
    auto& vm = realm.vm();

    // A message that can't be serialized rejects the promise rather than throwing.
    auto json = JS::JSONObject::stringify_impl(vm, message, JS::js_undefined(), JS::js_undefined());
    if (json.is_error())
        return WebIDL::create_rejected_promise(realm, json.release_error().value());
    if (!json.value().has_value())
        return WebIDL::create_rejected_promise(realm, JS::TypeError::create(realm, "The message can't be serialized as JSON"_utf16));

    if (context.is_detached())
        return WebIDL::create_rejected_promise(realm, JS::TypeError::create(realm, "The extension context is detached"_utf16));

    auto promise = WebIDL::create_promise(realm);
    auto request_id = m_next_request_id++;
    m_pending_sends.set(request_id, PendingSend { GC::make_root(promise), GC::make_root(realm), &context.page(), &context });
    context.page().client().page_did_send_extension_runtime_message(context.extension_id(), request_id, context.sender(), json.value()->to_utf8(), context.context_id());
    return promise;
}

void MessageRouter::complete(Page& page, u64 request_id, Web::Extensions::MessageResult const& reply_json)
{
    auto candidate = m_pending_sends.get(request_id);
    if (!candidate.has_value() || candidate->page.ptr() != &page)
        return;
    auto pending = m_pending_sends.take(request_id);

    auto& realm = *pending->realm;
    HTML::TemporaryExecutionContext execution_context { realm, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
    auto value = JS::js_undefined();
    if (reply_json.value.has<MessageResult::Error>()) {
        WebIDL::reject_promise(realm, *pending->promise, JS::Error::create(realm, Utf16String::from_utf8(reply_json.value.get<MessageResult::Error>().message)));
        return;
    }
    if (reply_json.value.has<MessageResult::Reply>()) {
        auto parsed = JS::JSONObject::parse_json(realm.vm(), Utf16String::from_utf8(reply_json.value.get<MessageResult::Reply>().json));
        if (!parsed.is_error())
            value = parsed.value();
    }
    WebIDL::resolve_promise(realm, *pending->promise, value);
}

GC::Ref<JS::PromiseCapability> MessageRouter::send_to_tab(MessagingContext& context, i64 tab_id, Optional<i64> frame_id, JS::Value message)
{
    auto& realm = context.realm();
    auto& vm = realm.vm();

    auto json = JS::JSONObject::stringify_impl(vm, message, JS::js_undefined(), JS::js_undefined());
    if (json.is_error())
        return WebIDL::create_rejected_promise(realm, json.release_error().value());
    if (!json.value().has_value())
        return WebIDL::create_rejected_promise(realm, JS::TypeError::create(realm, "The message can't be serialized as JSON"_utf16));

    if (context.is_detached())
        return WebIDL::create_rejected_promise(realm, JS::TypeError::create(realm, "The extension context is detached"_utf16));

    auto promise = WebIDL::create_promise(realm);
    auto request_id = m_next_request_id++;
    m_pending_sends.set(request_id, PendingSend { GC::make_root(promise), GC::make_root(realm), &context.page(), &context });
    context.page().client().page_did_send_extension_tab_message(context.extension_id(), request_id, context.context_id(), tab_id, frame_id, json.value()->to_utf8());
    return promise;
}

GC::Ref<JS::PromiseCapability> MessageRouter::query_tabs(MessagingContext& context, String const& query_json)
{
    auto& realm = context.realm();
    if (context.is_detached())
        return WebIDL::create_rejected_promise(realm, JS::TypeError::create(realm, "The extension context is detached"_utf16));
    auto promise = WebIDL::create_promise(realm);
    auto request_id = m_next_request_id++;
    m_pending_sends.set(request_id, PendingSend { GC::make_root(promise), GC::make_root(realm), &context.page(), &context });
    context.page().client().page_did_request_extension_tabs_query(context.context_id(), request_id, query_json);
    return promise;
}

GC::Ref<JS::PromiseCapability> MessageRouter::request_storage(MessagingContext& context, StorageRequest const& request, Optional<JsonObject> defaults)
{
    auto& realm = context.realm();
    if (context.is_detached())
        return WebIDL::create_rejected_promise(realm, JS::TypeError::create(realm, "The extension context is detached"_utf16));
    auto promise = WebIDL::create_promise(realm);
    auto request_id = m_next_request_id++;
    m_pending_storage.set(request_id, { { GC::make_root(promise), GC::make_root(realm), &context.page(), &context }, move(defaults) });
    context.page().client().page_did_request_extension_storage(context.context_id(), request_id, request);
    return promise;
}

void MessageRouter::complete_storage(Page& page, u64 request_id, StorageResult const& result)
{
    auto candidate = m_pending_storage.get(request_id);
    if (!candidate.has_value() || candidate->sender.page.ptr() != &page)
        return;
    auto pending = m_pending_storage.take(request_id);
    auto& realm = *pending->sender.realm;
    HTML::TemporaryExecutionContext execution_context { realm, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
    if (result.type == StorageResult::Type::Error) {
        WebIDL::reject_promise(realm, *pending->sender.promise, JS::Error::create(realm, Utf16String::from_utf8(result.json_or_error)));
        return;
    }
    JS::Value value = JS::js_undefined();
    if (result.type == StorageResult::Type::Bytes)
        value = JS::Value(result.bytes);
    if (result.type == StorageResult::Type::Keys) {
        auto parsed = JsonValue::from_string(result.json_or_error);
        if (parsed.is_error() || !parsed.value().is_array()) {
            WebIDL::reject_promise(realm, *pending->sender.promise, JS::Error::create(realm, "Invalid storage response"_utf16));
            return;
        }
        GC::RootVector<JS::Value> keys;
        parsed.value().as_array().for_each([&](auto const& key) { keys.append(JS::PrimitiveString::create(realm.vm(), Utf16String::from_utf8(key.as_string()))); });
        value = JS::Array::create_from(realm, keys);
    }
    if (result.type == StorageResult::Type::Items) {
        auto parsed = JsonValue::from_string(result.json_or_error);
        if (parsed.is_error() || !parsed.value().is_object()) {
            WebIDL::reject_promise(realm, *pending->sender.promise, JS::Error::create(realm, "Invalid storage response"_utf16));
            return;
        }
        if (pending->defaults.has_value()) {
            parsed.value().as_object().for_each_member([&](auto const& key, auto const& item) { pending->defaults->set(key, item); });
            value = storage_value_from_json(realm, *pending->defaults);
        } else {
            value = storage_value_from_json(realm, parsed.value());
        }
    }
    WebIDL::resolve_promise(realm, *pending->sender.promise, value);
}

GC::Ref<JS::PromiseCapability> MessageRouter::call_api(MessagingContext& context, StringView method, JsonArray const& arguments)
{
    auto& realm = context.realm();
    if (context.is_detached())
        return WebIDL::create_rejected_promise(realm, JS::TypeError::create(realm, "The extension context is detached"_utf16));
    auto promise = WebIDL::create_promise(realm);
    auto request_id = m_next_request_id++;
    m_pending_sends.set(request_id, PendingSend { GC::make_root(promise), GC::make_root(realm), &context.page(), &context });
    context.page().client().page_did_call_extension_api(context.context_id(), request_id, MUST(String::from_utf8(method)), arguments.serialized());
    return promise;
}

void MessageRouter::dispatch_event(Page& page, String const& extension_id, u64 context_id, String const& event_name, String const& arguments_json)
{
    auto* context = context_for(page, context_id);
    if (!context || context->extension_id() != extension_id || context->is_detached())
        return;
    auto list = context->existing_event_listeners(event_name);
    if (!list)
        return;
    auto& realm = context->realm();
    HTML::TemporaryExecutionContext execution_context { realm, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
    auto parsed = JS::JSONObject::parse_json(realm.vm(), Utf16String::from_utf8(arguments_json));
    if (parsed.is_error() || !parsed.value().is_object() || !is<JS::Array>(parsed.value().as_object()))
        return;
    auto parsed_value = parsed.release_value();
    auto& array = static_cast<JS::Array&>(parsed_value.as_object());
    GC::RootVector<JS::Value> arguments;
    auto length = MUST(JS::length_of_array_like(realm.vm(), array));
    for (size_t i = 0; i < length; ++i)
        arguments.append(MUST(array.get(JS::PropertyKey { i })));
    auto listeners = list->listeners();
    for (auto listener : listeners) {
        if (context->is_detached())
            break;
        auto result = JS::call(realm.vm(), JS::Value { listener }, JS::js_undefined(), ReadonlySpan<JS::Value> { arguments.data(), arguments.size() });
        if (result.is_error())
            web_html_report_the_exception(&realm, JS::HostABI::value_to_abi(result.throw_completion().value()));
    }
}

void MessageRouter::dispatch_suspend(Page& page, String const& extension_id, u64 context_id, bool canceled)
{
    auto* context = context_for(page, context_id);
    if (context && context->extension_id() == extension_id && !context->is_detached()) {
        if (auto list = context->suspend_listeners(canceled)) {
            auto& realm = context->realm();
            HTML::TemporaryExecutionContext execution_context { realm, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
            auto listeners = list->listeners();
            for (auto listener : listeners) {
                if (context->is_detached())
                    break;
                auto result = JS::call(realm.vm(), JS::Value { listener }, JS::js_undefined());
                if (result.is_error())
                    web_html_report_the_exception(&realm, JS::HostABI::value_to_abi(result.throw_completion().value()));
            }
        }
    }
    // The page unloads once its listeners have run, whatever they started.
    if (!canceled)
        page.client().page_did_finish_extension_suspend(extension_id, context_id);
}

void MessageRouter::dispatch_storage_changed(Page& page, String const& id, u64 context_id, String const& json)
{
    auto parsed = JsonValue::from_string(json);
    if (parsed.is_error() || !parsed.value().is_object())
        return;
    auto area_name = parsed.value().as_object().get_string("areaName"sv);
    auto changed_items = parsed.value().as_object().get("changes"sv);
    if (!area_name.has_value() || !changed_items.has_value() || !changed_items->is_object())
        return;
    GC::RootVector<GC::Ref<MessagingContext>> targets;
    for (auto context : m_contexts) {
        // Hub names each context that may hear of the change.
        if (!context->is_detached() && &context->page() == &page && context->context_id() == context_id && context->extension_id() == id && context->descriptor().has_permission("storage"sv))
            targets.append(*context);
    }
    for (auto context : targets) {
        if (context->is_detached())
            continue;
        auto& realm = context->realm();
        HTML::TemporaryExecutionContext execution_context { realm, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
        auto changes = storage_value_from_json(realm, *changed_items);
        // storage.onChanged also gets the area's name, and the area's own onChanged doesn't.
        for (bool of_the_area : { false, true }) {
            auto list = of_the_area ? context->storage_area_listeners(*area_name) : context->storage_listeners();
            if (!list)
                continue;
            auto listeners = list->listeners();
            for (auto listener : listeners) {
                if (context->is_detached())
                    break;
                Array<JS::Value, 2> arguments { changes, JS::PrimitiveString::create(realm.vm(), Utf16String::from_utf8(*area_name)) };
                auto result = JS::call(realm.vm(), JS::Value { listener }, JS::js_undefined(), ReadonlySpan<JS::Value> { arguments }.slice(0, of_the_area ? 1 : 2));
                if (result.is_error())
                    web_html_report_the_exception(&realm, JS::HostABI::value_to_abi(result.throw_completion().value()));
            }
        }
    }
}

static GC::Ref<JS::Object> sender_object(JS::Realm& realm, MessageSender const& sender)
{
    auto object = JS::Object::create(realm, realm.intrinsics().object_prototype());
    auto attributes = JS::Attribute::Writable | JS::Attribute::Enumerable | JS::Attribute::Configurable;
    object->define_direct_property("id"_utf16_fly_string, JS::PrimitiveString::create(realm.vm(), Utf16String::from_utf8(sender.extension_id)), attributes);
    if (sender.url.has_value())
        object->define_direct_property("url"_utf16_fly_string, JS::PrimitiveString::create(realm.vm(), Utf16String::from_utf8(*sender.url)), attributes);
    if (sender.tab_json.has_value()) {
        if (auto tab = JS::JSONObject::parse_json(realm.vm(), Utf16String::from_utf8(*sender.tab_json)); !tab.is_error())
            object->define_direct_property("tab"_utf16_fly_string, tab.value(), attributes);
    }
    if (sender.frame_id.has_value())
        object->define_direct_property("frameId"_utf16_fly_string, JS::Value(static_cast<double>(*sender.frame_id)), attributes);
    return object;
}

void MessageRouter::dispatch(Page& page, String const& extension_id, u64 dispatch_id, MessageSender const& sender, String const& message_json, u64 context_id)
{
    struct Target {
        GC::Root<MessagingContext> context;
        GC::RootVector<GC::Ref<JS::FunctionObject>> listeners;
    };
    Vector<Target> targets;
    for (auto context : m_contexts) {
        if (!context->is_detached() && &context->page() == &page && context->extension_id() == extension_id && context->context_id() == context_id)
            targets.append({ GC::make_root(*context), context->message_listeners().listeners() });
    }

    auto collector = page.heap().allocate<ReplyCollector>(page, dispatch_id);
    // Every listener is counted before any runs, so an early reply can't finish the count under a later one.
    size_t listener_count = 0;
    for (auto const& target : targets)
        listener_count += target.listeners.size();
    if (listener_count == 0) {
        page.client().page_did_reply_to_extension_runtime_message(dispatch_id, MessageResult::NoListener {});
        return;
    }
    m_pending_dispatches.set(dispatch_id, PendingDispatch { GC::make_root(collector), targets[0].context.ptr() });
    for (size_t i = 0; i < listener_count; ++i)
        collector->expect_answer();

    for (auto const& target : targets) {
        auto const& context = target.context;
        if (context->is_detached()) {
            for (size_t i = 0; i < target.listeners.size(); ++i)
                collector->decline();
            continue;
        }
        auto& realm = context->realm();
        auto& vm = realm.vm();
        HTML::TemporaryExecutionContext execution_context { realm, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };

        auto message = JS::JSONObject::parse_json(vm, Utf16String::from_utf8(message_json));
        if (message.is_error()) {
            for (size_t i = 0; i < target.listeners.size(); ++i)
                collector->decline();
            continue;
        }
        auto sender_value = sender_object(realm, sender);

        for (auto const& listener : target.listeners) {
            if (context->is_detached()) {
                collector->decline();
                continue;
            }
            // sendResponse answers once; a later call, or one after the context is gone, does nothing.
            auto send_response = JS::NativeFunction::create(
                realm, "sendResponse"_utf16_fly_string, GC::create_function(realm.heap(), GC::captures(collector, GC::Ref { *context }), [](auto& collector, auto& context, JS::VM& vm) -> JS::ThrowCompletionOr<JS::Value> {
                    if (!context->is_detached())
                        collector->reply(context->realm(), vm.argument(0));
                    return JS::js_undefined();
                }));

            Array<JS::Value, 3> arguments { message.value(), JS::Value { sender_value }, JS::Value { send_response } };
            auto result = JS::call(vm, JS::Value { listener }, JS::js_undefined(), ReadonlySpan<JS::Value> { arguments });
            if (result.is_error()) {
                collector->decline();
                continue;
            }
            auto value = result.value();

            // Returning true keeps the channel open for a later sendResponse.
            if (value.is_boolean() && value.as_bool())
                continue;

            // A returned promise answers with what it resolves to, or declines when it rejects.
            if (value.is_object() && is<JS::Promise>(value.as_object())) {
                auto promise = WebIDL::create_resolved_promise(realm, value);
                WebIDL::react_to_promise(
                    promise,
                    GC::create_function(vm.heap(), GC::captures(collector, GC::Ref { *context }), [](auto& collector, auto& context, JS::Value resolved) -> WebIDL::ExceptionOr<JS::Value> {
                        if (!context->is_detached())
                            collector->reply(context->realm(), resolved);
                        else
                            collector->decline();
                        return JS::js_undefined();
                    }),
                    GC::create_function(vm.heap(), GC::captures(collector), [](auto& collector, JS::Value) -> WebIDL::ExceptionOr<JS::Value> {
                        collector->decline();
                        return JS::js_undefined();
                    }));
                continue;
            }

            // Anything else ends this listener's part without an answer.
            collector->decline();
        }
    }
}

MessagingContext* MessageRouter::context_for(Page& page, u64 context_id)
{
    auto context = m_contexts_by_id.get(context_id);
    if (!context.has_value() || (*context)->is_detached() || &(*context)->page() != &page)
        return nullptr;
    return context->ptr();
}

GC::Ref<JS::Object> MessageRouter::connect(MessagingContext& context, Optional<String> target_extension_id, String const& name)
{
    auto port_id = m_next_port_id++;
    auto port = Port::create(context, port_id, 0, name);
    context.page().client().page_did_connect_extension_runtime(context.context_id(), port_id, target_extension_id, name);
    return port->object();
}

void MessageRouter::dispatch_connect(Page& page, u64 context_id, u64 channel_id, u64 port_id, String const& name, MessageSender const& sender)
{
    auto* context = context_for(page, context_id);
    if (!context || context->extension_id() != sender.extension_id || !context->connect_listeners() || context->connect_listeners()->is_empty()) {
        page.client().page_did_ack_extension_runtime_connect(context_id, channel_id, false);
        return;
    }
    auto rooted_context = GC::make_root(*context);
    auto& realm = context->realm();
    HTML::TemporaryExecutionContext execution_context { realm, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
    auto listeners = context->connect_listeners()->listeners();
    auto port = GC::make_root(Port::create(*context, port_id, channel_id, name, sender_object(realm, sender)));
    for (auto listener : listeners) {
        if (context->is_detached())
            break;
        auto result = JS::call(realm.vm(), *listener, JS::js_undefined(), JS::Value { &port->object() });
        if (result.is_error())
            web_html_report_the_exception(&realm, JS::HostABI::value_to_abi(result.throw_completion().value()));
    }
    page.client().page_did_ack_extension_runtime_connect(context_id, channel_id, true);
}

void MessageRouter::complete_connect(Page& page, u64 context_id, u64 port_id, u64 channel_id, Optional<String> const& error)
{
    auto* context = context_for(page, context_id);
    auto port = context ? context->live_ports().get(port_id) : Optional<GC::Ref<Port>&> {};
    if (!port.has_value()) {
        if (channel_id)
            page.client().page_did_disconnect_extension_port(context_id, channel_id, port_id);
        return;
    }
    auto rooted_port = GC::make_root(*port);
    if (error.has_value())
        rooted_port->receive_disconnect(error);
    else
        rooted_port->connected(channel_id);
}

// The answers of a dispatch's blocking listeners, sent once every one has answered, thrown, or settled its promise.
struct WebRequestAnswers : public RefCounted<WebRequestAnswers> {
    GC_HOLDS_NO_CELL_EDGES;
    GC::Root<Page> page;
    u64 dispatch_id { 0 };
    size_t outstanding { 1 };
    Vector<String> answers;

    void add(JS::VM& vm, JS::Value value)
    {
        if (value.is_object() && !value.is_function()) {
            if (auto json = JS::JSONObject::stringify_impl(vm, value, JS::js_undefined(), JS::js_undefined()); !json.is_error() && json.value().has_value())
                answers.append(json.value()->to_utf8());
        }
        settle();
    }
    void settle()
    {
        if (--outstanding == 0)
            page->client().page_did_answer_extension_web_request_event(dispatch_id, move(answers));
    }
};

void MessageRouter::dispatch_web_request_event(Page& page, u64 context_id, u64 dispatch_id, Vector<u64> const& listener_ids, String const& details_json, bool wants_answer)
{
    // Hub waits for an answer, so one goes back even when no listener is left to give one.
    RefPtr<WebRequestAnswers> answers;
    if (wants_answer) {
        answers = adopt_ref(*new WebRequestAnswers);
        answers->page = GC::make_root(page);
        answers->dispatch_id = dispatch_id;
    }
    ScopeGuard settle_dispatch = [&] {
        if (answers)
            answers->settle();
    };

    auto* context = context_for(page, context_id);
    if (!context || context->is_detached())
        return;
    auto listeners = context->web_request_listeners();
    if (!listeners)
        return;
    auto& realm = context->realm();
    auto& vm = realm.vm();
    HTML::TemporaryExecutionContext execution_context { realm, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
    auto details_utf16 = Utf16String::from_utf8(details_json);
    for (auto listener_id : listener_ids) {
        if (context->is_detached())
            break;
        auto callback = listeners->callback_for(listener_id);
        auto const* found_record = listeners->record_for(listener_id);
        if (!callback || !found_record)
            continue;
        // The listener may remove itself or add others while it runs, so its record is copied before it's called.
        auto record = *found_record;
        auto rooted_callback = GC::make_root(*callback);
        auto parsed = JS::JSONObject::parse_json(vm, details_utf16);
        if (parsed.is_error() || !parsed.value().is_object())
            return;
        auto details = parsed.release_value();
        auto& object = details.as_object();
        // Only a listener that asked for headers gets them.
        if (!record.request_headers)
            MUST(object.internal_delete("requestHeaders"_utf16_fly_string));
        if (!record.response_headers)
            MUST(object.internal_delete("responseHeaders"_utf16_fly_string));
        auto result = JS::call(vm, JS::Value { rooted_callback.ptr() }, JS::js_undefined(), details);
        if (result.is_error()) {
            web_html_report_the_exception(&realm, JS::HostABI::value_to_abi(result.throw_completion().value()));
            continue;
        }
        // Only a blocking listener's return value is an answer; a promise answers with what it resolves to, and none
        // when it rejects.
        if (!answers || !record.blocking)
            continue;
        auto value = result.value();
        ++answers->outstanding;
        if (!value.is_object() || !is<JS::Promise>(value.as_object())) {
            answers->add(vm, value);
            continue;
        }
        auto promise = WebIDL::create_resolved_promise(realm, value);
        WebIDL::react_to_promise(
            promise,
            GC::create_function(vm.heap(), GC::captures(answers), [](auto& answers, JS::Value resolved) -> WebIDL::ExceptionOr<JS::Value> {
                answers->add(Bindings::main_thread_vm(), resolved);
                return JS::js_undefined();
            }),
            GC::create_function(vm.heap(), GC::captures(answers), [](auto& answers, JS::Value) -> WebIDL::ExceptionOr<JS::Value> {
                answers->settle();
                return JS::js_undefined();
            }));
    }
}

void MessageRouter::dispatch_port_message(Page& page, u64 context_id, u64 channel_id, u64 port_id, String const& json)
{
    auto* context = context_for(page, context_id);
    if (!context)
        return;
    auto port = context->live_ports().get(port_id);
    if (!port.has_value() || (*port)->channel_id() != channel_id)
        return;
    auto rooted_port = GC::make_root(*port);
    rooted_port->receive_message(json);
}

void MessageRouter::dispatch_port_disconnect(Page& page, u64 context_id, u64 port_id, Optional<String> const& error)
{
    auto* context = context_for(page, context_id);
    if (!context)
        return;
    auto port = context->live_ports().get(port_id);
    if (!port.has_value())
        return;
    auto rooted_port = GC::make_root(*port);
    rooted_port->receive_disconnect(error);
}

}
