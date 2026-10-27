/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/StringView.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>

namespace Web::Fetch::Infrastructure {

// The webRequest type extensions see for a request ("main_frame", "script", e.g.), from what it fetches and who asked.
FETCH_API StringView web_request_type_for(Optional<Request::Destination>, Optional<Request::InitiatorType>, Optional<Request::Initiator>);

}
