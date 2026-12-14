# Third-party notices

## Finder search design reference

Finder's instant search work drew on the architecture of [RustyFiles](https://github.com/gelenmedya/rustyfiles). The optional Windows IPC client follows the [Voidtools Everything IPC documentation](https://www.voidtools.com/support/everything/sdk/ipc_c_example/) and the published [ES IPC header](https://github.com/voidtools/ES/blob/8a88033f72bff11c1eebd35e51d6ed5c3caf8c22/src/everything_ipc.h).

## Stage Manager for Windows

The Stage Manager engine in `src/shell/palco.cpp` (parking windows off the desktop with a recovery journal, the stage and strip model, the window catalog rules and the foreground handling) is a C++ port of [stage-manager-for-windows](https://github.com/e1roy/stage-manager-for-windows) by e1roy, itself a fork of [renkai9418/stage-bar](https://github.com/renkai9418/stage-bar).

```
MIT License

Copyright (c) 2026 Renkai

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## perfect-freehand

The stroke outline in `src/notas/tinta.h` (pressure-sensitive pen and fountain-pen strokes in the Notes drawing sheet) is a C++ port of [perfect-freehand](https://github.com/steveruizok/perfect-freehand) by Steve Ruiz.

```
MIT License

Copyright (c) 2021 Stephen Ruiz Ltd

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
