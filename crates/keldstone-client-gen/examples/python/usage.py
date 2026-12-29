"""Example usage for a generated Python client.

Generate the client module next to this script first:

    cargo run -p keldstone-client-gen -- \
      --input examples/python/widgets-manifest.json \
      --language python \
      --output-path examples/python/widgets_client.py

Then run this example against a server serving that manifest contract:

    python3 examples/python/usage.py http://127.0.0.1:8080
"""

import sys

from widgets_client import (
    Client,
    GetWidgetInput,
    GetWidgetNotFoundError,
    bearer_auth,
)


def main(base_url: str) -> int:
    client = Client.with_auth(base_url, bearer_auth("example-token"))
    try:
        widget = client.get_widget(
            GetWidgetInput(widget_id="widget-1", verbose=True)
        )
    except GetWidgetNotFoundError as error:
        problem = error.problem
        print(f"widget not found: HTTP {error.status}: {problem.title if problem else ''}")
        return 1
    print(f"{widget.id}: {widget.name}")
    return 0


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(f"usage: {sys.argv[0]} <base-url>")
    raise SystemExit(main(sys.argv[1]))
