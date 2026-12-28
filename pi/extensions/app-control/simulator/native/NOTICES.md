# Notices

The code in this folder is Piton's. It follows what these projects found out about the Simulator, and parts are adapted from them.

- **simhost** (MIT, Copyright (c) 2026 Tornike Gomareli): the touch messages in `host.m`, and the keyboard in `guest.m`.
- **serve-sim** (<https://github.com/EvanBacon/serve-sim>, Apache License 2.0, Copyright 2026 Evan Bacon): reading the screen's elements in `host.m`, by the tree and by points. Changed: rewritten in Objective-C, with its own search order and output. The license is in `LICENSE-serve-sim`.
- **idb** (<https://github.com/facebook/idb>, MIT, Copyright (c) Meta Platforms, Inc. and affiliates): the accessibility bridge serve-sim's reader is based on.

## MIT License (simhost, idb)

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
