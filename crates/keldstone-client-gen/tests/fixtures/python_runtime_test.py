"""Runtime checks for a generated Python client fixture."""

import json
import sys
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer

sys.path.insert(0, sys.argv[1])
import manifest_client as api  # noqa: E402
import openapi_optional_client as optional_api  # noqa: E402

requests = []


class Handler(BaseHTTPRequestHandler):
    def _reply(self, status, body=b"", content_type="application/json"):
        self.send_response(status)
        if body:
            self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if body:
            self.wfile.write(body)

    def _record(self):
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length) if length else b""
        headers = {name.lower(): value for name, value in self.headers.items()}
        requests.append((self.command, self.path, headers, body))
        return body

    def do_GET(self):
        self._record()
        expected = (
            "/api/items/a%20b%2Fc"
            "?q=x+y%26z&sort=desc&tags=alpha+beta&tags=gamma"
        )
        if self.path != expected:
            self._reply(404, b'{"title":"missing","status":404}')
            return
        payload = {
            "id": "item-1",
            "name": "Widget",
            "email": None,
            "priority": "high",
            "labels": ["a", "b"],
            "metadata": {"source": "test"},
            "status": {"kind": "suspended"},
        }
        self._reply(200, json.dumps(payload).encode("utf-8"))

    def do_POST(self):
        body = self._record()
        if self.path == "/optional/items":
            payload = b'{"id":"item-3","name":"Optional"}'
            self._reply(201, payload)
            return
        if self.path != "/api/items":
            self._reply(404, b'{"title":"missing","status":404}')
            return
        expected = {
            "details": {"note": "careful"},
            "labels": ["new"],
            "name": "Gadget",
            "priority": "high",
        }
        if json.loads(body.decode("utf-8")) != expected:
            self._reply(400, b'{"title":"bad body","status":400}')
            return
        post_count = sum(1 for method, *_ in requests if method == "POST")
        if post_count == 1:
            self._reply(201, b'{"id":"item-2","name":"Gadget"}')
        else:
            self._reply(
                409,
                b'{"type":"https://example.test/problems/item-conflict",'
                b'"title":"Item conflict","status":409}',
            )

    def do_DELETE(self):
        self._record()
        if self.path != "/api/items/it%20em":
            self._reply(404, b'{"title":"missing","status":404}')
            return
        delete_count = sum(1 for method, *_ in requests if method == "DELETE")
        if delete_count == 1:
            self._reply(204)
        else:
            self._reply(500, b"oops", "text/plain")

    def log_message(self, format, *args):
        return


server = HTTPServer(("127.0.0.1", 0), Handler)
thread = threading.Thread(target=server.serve_forever, daemon=True)
thread.start()
try:
    server_root = f"http://127.0.0.1:{server.server_address[1]}"
    base_url = f"{server_root}/api"
    client = api.Client.with_auth(
        base_url,
        api.bearer_auth("s3cret"),
        timeout=5,
    )
    item = client.get_item(
        api.GetItemInput(
            item_id="a b/c",
            q="x y&z",
            sort=api.GetItemInputSort.Desc,
            tags=["alpha beta", "gamma"],
            x_labels=["one", "two"],
            x_trace="trace value",
        )
    )
    assert item.id == "item-1"
    assert item.name == "Widget"
    assert item.email is None
    assert item.priority is api.GetItemResponsePriority.High
    assert item.labels == ["a", "b"]
    assert item.metadata == {"source": "test"}
    assert isinstance(item.status, api.GetItemResponseStatusSuspended)
    assert item.status.kind is api.GetItemResponseStatusSuspendedKind.Suspended
    assert item.status.reason is None

    get_request = requests[0]
    assert get_request[0] == "GET"
    assert get_request[1] == (
        "/api/items/a%20b%2Fc"
        "?q=x+y%26z&sort=desc&tags=alpha+beta&tags=gamma"
    )
    assert get_request[2]["authorization"] == "Bearer s3cret"
    assert get_request[2]["x-trace"] == "trace value"
    assert get_request[2]["x-labels"] == "one, two"

    create_input = api.CreateItemInput(
        draft=api.CreateItemBody(
            name="Gadget",
            priority=api.CreateItemBodyPriority.High,
            labels=["new"],
            details=api.CreateItemBodyDetails(note="careful"),
        )
    )
    created = client.create_item(create_input)
    assert created.id == "item-2"
    assert created.name == "Gadget"
    try:
        client.create_item(create_input)
    except api.CreateItemConflictError as error:
        assert error.status == 409
        assert error.problem is not None
        assert error.problem.title == "Item conflict"
        assert (
            error.problem.type_uri
            == "https://example.test/problems/item-conflict"
        )
    else:
        raise AssertionError("expected a declared conflict error")

    post_requests = [request for request in requests if request[0] == "POST"]
    assert len(post_requests) == 2
    assert post_requests[0][1] == "/api/items"
    assert post_requests[0][2]["content-type"] == "application/json"
    assert json.loads(post_requests[0][3].decode("utf-8")) == {
        "details": {"note": "careful"},
        "labels": ["new"],
        "name": "Gadget",
        "priority": "high",
    }

    private_client = api.Client.with_auth(
        base_url,
        api.api_key_auth("x-api-key", "key-123"),
        timeout=5,
    )
    assert (
        private_client.delete_item(api.DeleteItemInput(item_id="it em")) is None
    )
    try:
        private_client.delete_item(api.DeleteItemInput(item_id="it em"))
    except api.ClientError as error:
        assert error.status == 500
        assert error.problem is not None
        assert error.problem.title == "HTTP 500"
        assert error.problem.type_uri == "about:blank"
    else:
        raise AssertionError("expected an undeclared client error")
    delete_request = requests[-1]
    assert delete_request[0] == "DELETE"
    assert delete_request[1] == "/api/items/it%20em"
    assert delete_request[2]["x-api-key"] == "key-123"

    auth = api.api_key_auth("x-api-key", "super-secret-token")
    assert "super-secret-token" not in repr(auth)
    assert "x-api-key" in repr(auth)

    problem = api.ProblemDetails.from_dict(
        {"type": "https://example.test/problems/x", "title": "Broken", "status": 409}
    )
    assert problem.to_dict()["type"] == "https://example.test/problems/x"

    optional_client = optional_api.Client(f"{server_root}/optional", timeout=5)
    optional_without_body = optional_client.post_items(optional_api.PostItemsInput())
    assert optional_without_body.id == "item-3"
    request_without_body = requests[-1]
    assert request_without_body[0] == "POST"
    assert request_without_body[1] == "/optional/items"
    assert request_without_body[2].get("content-type") is None
    assert request_without_body[3] == b""

    optional_with_body = optional_client.post_items(
        optional_api.PostItemsInput(
            body=optional_api.PostItemsBody(
                name="Optional",
                priority=optional_api.PostItemsBodyPriority.Low,
            )
        )
    )
    assert optional_with_body.name == "Optional"
    request_with_body = requests[-1]
    assert request_with_body[0] == "POST"
    assert request_with_body[1] == "/optional/items"
    assert request_with_body[2]["content-type"] == "application/json"
    assert json.loads(request_with_body[3].decode("utf-8")) == {
        "name": "Optional",
        "priority": "low",
    }
finally:
    server.shutdown()
    server.server_close()
    thread.join(timeout=5)

print("python runtime checks passed")
