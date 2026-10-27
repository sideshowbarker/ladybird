/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Engine/NetworkLoadRequest.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/WebRequestType.h>
#include <LibWeb/Extensions/ExtensionSet.h>
#include <LibWeb/Extensions/WebRequestType.h>
#include <LibWeb/Page/Page.h>

namespace Web::Extensions {

using Request = Fetch::Infrastructure::Request;

static Optional<Requests::WebRequestContext> web_request_context_for(StringView type, bool is_navigation, Fetch::Infrastructure::WebRequestDetails const& details, Page const* page)
{
    auto extensions = ExtensionSet::the().extensions();
    if (!any_of(extensions, [](auto const& extension) { return extension.has_permission("webRequest"sv); }))
        return {};

    Requests::WebRequestContext context;
    context.serial = details.serial;
    context.type = MUST(String::from_utf8(type));
    context.page_id = page && page->has_top_level_traversable() ? page->client().id().value() : 0;
    context.is_navigation = is_navigation;
    context.origin_url = details.document_url;
    if (!is_navigation)
        context.document_url = details.document_url;
    if (details.navigable.has_value())
        context.navigable = Requests::WebRequestNavigable { details.navigable->namespace_id, details.navigable->local_id };
    return context;
}

Optional<Requests::WebRequestContext> web_request_context_for(Request const& request, Page const& page)
{
    return web_request_context_for(Fetch::Infrastructure::web_request_type_for(request.destination(), request.initiator_type(), request.initiator()), request.mode() == Request::Mode::Navigate, request.web_request_details(), &page);
}

Optional<Requests::WebRequestContext> web_request_context_for(Fetch::Engine::NetworkLoadRequest const& request, Page const* page)
{
    return web_request_context_for(Fetch::Infrastructure::web_request_type_for(request.destination(), request.initiator_type(), request.initiator()), request.request_mode() == Request::Mode::Navigate, request.web_request_details(), page);
}

}
