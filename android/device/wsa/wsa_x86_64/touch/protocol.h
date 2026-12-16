/*
 * Copyright 2026 Marek Wesołowski - wesmar
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *      http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

// The keymapper's touch protocol between WSA-Rust.exe on Windows (src/keymap/TouchProtocol.h, kept
// identical) and wsa-touch in Android. Little-endian, over vsock port "WSKM"; the host connects.
//
// Every message is a Frame followed by `length` bytes of payload.
//   host -> daemon  kOpHello     payload: uint32 protocol version
//   daemon -> host  kOpHello     payload: HelloAnswer
//   host -> daemon  kOpContacts  count contacts, payload: Contact[count]; one input frame in Android
//                                (one SYN_REPORT), so fingers that move together arrive together
//   host -> daemon  kOpRelease   lifts every finger (no payload); also done when the host goes away
//   host -> daemon  kOpTarget    payload: the package name of the Android app in front on Windows
//                                (ASCII, no terminator, at most kMaxPackage bytes); since version 2.
//                                WSA gives every monitor an Android display of its own: Android ties
//                                the touchscreen to the display that shows this app.
#pragma once

#include <stdint.h>

namespace wsa::touch {

constexpr uint32_t kPort = 0x57534B4D;   // "WSKM"
constexpr uint32_t kMagic = 0x4D4B5357;  // 'W','S','K','M' in memory
constexpr uint32_t kVersion = 2;

constexpr uint8_t kOpHello = 1, kOpContacts = 2, kOpRelease = 3, kOpTarget = 4;

constexpr uint8_t kSlots = 10;            // fingers at once
constexpr uint16_t kMaxCoordinate = 0xFFFF;  // x and y: 0..65535 across the touchscreen's display

struct Frame {
  uint32_t magic = kMagic;
  uint8_t op = 0;
  uint8_t count = 0;
  uint16_t length = 0;
};
static_assert(sizeof(Frame) == 8);

// One finger. A slot is down from the first contact with kDown until one without it.
constexpr uint8_t kDown = 0x01;
struct Contact {
  uint8_t slot = 0;
  uint8_t flags = 0;
  uint16_t x = 0;
  uint16_t y = 0;
  uint16_t reserved = 0;
};
static_assert(sizeof(Contact) == 8);

struct HelloAnswer {
  uint32_t version = kVersion;
  uint8_t slots = kSlots;
  uint8_t reserved[3] = {};
};
static_assert(sizeof(HelloAnswer) == 8);

// A system property's value at most (PROP_VALUE_MAX - 1): the daemon publishes the package in one.
constexpr uint16_t kMaxPackage = 91;

// Version 1 daemons take at most kSlots contacts (80 bytes): the host sends kOpTarget only to
// version 2 and later.
constexpr uint16_t kMaxPayload = 96;
static_assert(kMaxPayload >= kSlots * sizeof(Contact) && kMaxPayload >= kMaxPackage);

}  // namespace wsa::touch
