# ADR 0006: Peer disconnect, half-close, and handler cancellation

- Status: Accepted (narrows a sentence in the approved plan)
- Date: 2026-12-25

## Context

The approved plan says that a client disconnect cancels the handler future.
HTTP/1.1 makes that rule unsafe as stated. A client can half-close its write
side (FIN) after sending a complete request and still wait for the response;
RFC 9112 §9.6 explicitly says a half-close does not delimit a request and does
not mean the client is no longer interested in the response. Treating FIN as an
abort would violate that conformance requirement (H1-CONN-008).

A reset (RST) is different, but detecting it while a handler runs requires
transport-specific monitoring outside the read/write path. No byte may be
consumed from the connection during the handler without preserving it for a
later request, and an idle connection gives a generic byte-stream abstraction
no portable reset signal.

## Decision

1. A peer FIN is not an abort. A complete request still receives its response,
   even if the peer has half-closed its write side.
2. If a response write fails, writing stops and the response body stream is
   dropped. An already-running handler whose response has not yet started
   cannot be cancelled by that write failure, because no write has occurred.
3. Expiry of the server's graceful-shutdown window aborts connection tasks and
   therefore drops their in-flight handler futures.
4. Reset detection while no write is in progress is not implemented in the M1
   engine. If added later, it must distinguish a reset from a FIN and preserve
   half-close support. It cannot be assumed to exist on generic transports.
5. The framework will bound hung handlers with handler timeouts. Those timeouts,
   not peer FIN, are the first-release cancellation mechanism.
6. Requirement H1-RESP-008 is recorded as Partial: interim/final ordering,
   exactly-one final response, and write-failure stream dropping are tested;
   peer-disconnect handler cancellation is deferred.

## Consequences

- A handler may continue doing work after the client has gone away until it
  finishes, a handler timeout fires, or shutdown cancels it.
- Half-closed clients continue to receive correct responses.
- The approved plan's "client disconnect cancels the handler future" sentence
  is narrowed by this ADR. A future cancellation feature must be
  transport-aware and must not regress H1-CONN-008.
