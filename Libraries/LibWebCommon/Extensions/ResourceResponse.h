/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/StringView.h>
#include <LibHTTP/HeaderList.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/Extensions/ExtensionDescriptor.h>

namespace Web::Extensions {

// The headers of a response for an extension's resource: the type guessed from the path, a policy that lets any page
// embed the resources the extension exposes, and the extension's own content security policy for its documents.
WEBCOMMON_API NonnullRefPtr<HTTP::HeaderList> response_headers_for_extension_resource(StringView path, ExtensionDescriptor const&);

}
