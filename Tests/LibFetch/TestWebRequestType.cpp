/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/WebRequestType.h>
#include <LibTest/TestCase.h>

using Request = Web::Fetch::Infrastructure::Request;

static StringView type_of(Optional<Request::Destination> destination, Optional<Request::InitiatorType> initiator_type = {}, Optional<Request::Initiator> initiator = {})
{
    return Web::Fetch::Infrastructure::web_request_type_for(destination, initiator_type, initiator);
}

TEST_CASE(web_request_type_for_maps_destinations)
{
    EXPECT_EQ(type_of(Request::Destination::Document), "main_frame"sv);
    EXPECT_EQ(type_of(Request::Destination::IFrame), "sub_frame"sv);
    EXPECT_EQ(type_of(Request::Destination::Frame), "sub_frame"sv);
    EXPECT_EQ(type_of(Request::Destination::Object), "object"sv);
    EXPECT_EQ(type_of(Request::Destination::Embed), "object"sv);
    EXPECT_EQ(type_of(Request::Destination::Style), "stylesheet"sv);
    EXPECT_EQ(type_of(Request::Destination::Script), "script"sv);
    EXPECT_EQ(type_of(Request::Destination::Worker), "script"sv);
    EXPECT_EQ(type_of(Request::Destination::SharedWorker), "script"sv);
    EXPECT_EQ(type_of(Request::Destination::AudioWorklet), "script"sv);
    EXPECT_EQ(type_of(Request::Destination::Image), "image"sv);
    EXPECT_EQ(type_of(Request::Destination::Image, {}, Request::Initiator::ImageSet), "imageset"sv);
    EXPECT_EQ(type_of(Request::Destination::Font), "font"sv);
    EXPECT_EQ(type_of(Request::Destination::Audio), "media"sv);
    EXPECT_EQ(type_of(Request::Destination::Video), "media"sv);
    EXPECT_EQ(type_of(Request::Destination::Track), "media"sv);
    EXPECT_EQ(type_of(Request::Destination::Report), "csp_report"sv);
    EXPECT_EQ(type_of(Request::Destination::XSLT), "xslt"sv);
    EXPECT_EQ(type_of(Request::Destination::JSON), "json"sv);
    EXPECT_EQ(type_of(Request::Destination::Manifest), "web_manifest"sv);
    EXPECT_EQ(type_of({}, Request::InitiatorType::Fetch), "xmlhttprequest"sv);
    EXPECT_EQ(type_of({}, Request::InitiatorType::XMLHttpRequest), "xmlhttprequest"sv);
    EXPECT_EQ(type_of({}, Request::InitiatorType::Beacon), "beacon"sv);
    EXPECT_EQ(type_of({}, Request::InitiatorType::Ping), "ping"sv);
    EXPECT_EQ(type_of({}), "other"sv);
    EXPECT_EQ(type_of(Request::Destination::Text), "other"sv);
}
