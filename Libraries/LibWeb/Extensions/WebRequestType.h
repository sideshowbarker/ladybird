/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibRequests/WebRequestContext.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::Fetch::Engine {

class NetworkLoadRequest;

}

namespace Web::Extensions {

// What extensions' webRequest listeners are told about a request of the page, while an enabled extension may listen.
WEB_API Optional<Requests::WebRequestContext> web_request_context_for(Fetch::Infrastructure::Request const&, Page const&);
WEB_API Optional<Requests::WebRequestContext> web_request_context_for(Fetch::Engine::NetworkLoadRequest const&, Page const*);

}
