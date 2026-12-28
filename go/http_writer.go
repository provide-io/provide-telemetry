// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import "net/http"

// _statusWriter observes the first final status, including implicit writes.
// It lets net/http handle invalid codes, interim responses and repeated writes.
type _statusWriter struct {
	http.ResponseWriter
	status int
}

func (w *_statusWriter) Unwrap() http.ResponseWriter { return w.ResponseWriter }

func (w *_statusWriter) WriteHeader(code int) {
	w.ResponseWriter.WriteHeader(code)
	if w.status == 0 && (code == http.StatusSwitchingProtocols || code >= http.StatusOK) {
		w.status = code
	}
}

func (w *_statusWriter) Write(p []byte) (int, error) {
	w.implicitOK()
	return w.ResponseWriter.Write(p)
}

func (w *_statusWriter) implicitOK() {
	if w.status == 0 {
		w.status = http.StatusOK
	}
}

type _flushWriter struct{ *_statusWriter }

func (w _flushWriter) Flush() { _ = w.FlushError() }

func (w _flushWriter) FlushError() error {
	w.implicitOK()
	return http.NewResponseController(w.ResponseWriter).Flush()
}

// Preserve the optional interfaces exposed by net/http's HTTP/1 and HTTP/2
// writers. A handler's type assertions must reflect the underlying transport.
func (w *_statusWriter) wrap() http.ResponseWriter {
	h, hijack := w.ResponseWriter.(http.Hijacker)
	p, push := w.ResponseWriter.(http.Pusher)
	if _, flush := w.ResponseWriter.(http.Flusher); flush {
		return _flushWriter{w}.wrapWith(h, p)
	}
	switch {
	case hijack && push:
		return struct {
			*_statusWriter
			http.Hijacker
			http.Pusher
		}{w, h, p}
	case hijack:
		return struct {
			*_statusWriter
			http.Hijacker
		}{w, h}
	case push:
		return struct {
			*_statusWriter
			http.Pusher
		}{w, p}
	default:
		return w
	}
}

func (w _flushWriter) wrapWith(h http.Hijacker, p http.Pusher) http.ResponseWriter {
	// Keep the interface checks inside coverage blocks. Go does not
	// instrument the case expressions of a tagless switch.
	if h != nil && p != nil {
		return struct {
			_flushWriter
			http.Hijacker
			http.Pusher
		}{w, h, p}
	}
	if h != nil {
		return struct {
			_flushWriter
			http.Hijacker
		}{w, h}
	}
	if p != nil {
		return struct {
			_flushWriter
			http.Pusher
		}{w, p}
	}
	return w
}
