/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/MimeData.h>
#include <LibWebCommon/Extensions/Localization.h>
#include <LibWebCommon/Extensions/ResourceResponse.h>

namespace Web::Extensions {

NonnullRefPtr<HTTP::HeaderList> response_headers_for_extension_resource(StringView path, ExtensionDescriptor const& extension)
{
    return HTTP::HeaderList::create({
        { "Access-Control-Allow-Origin"sv, "*"sv },
        { "Cross-Origin-Resource-Policy"sv, "cross-origin"sv },
        { "Content-Security-Policy"sv, extension.extension_pages_csp.to_byte_string() },
        { "Content-Type"sv, Core::guess_mime_type_based_on_filename(path) },
    });
}

Optional<ByteString> localized_extension_stylesheet(StringView path, ReadonlyBytes contents, HashMap<String, String> const& messages)
{
    if (Core::guess_mime_type_based_on_filename(path) != "text/css"sv)
        return {};
    return MUST(substitute_message_tokens(StringView { contents }, messages, UnknownMessage::Keep));
}

}
