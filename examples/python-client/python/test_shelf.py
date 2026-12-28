import json
from datetime import UTC, date, datetime

import httpx
import pytest
from pydantic import ValidationError
from shelf import OPERATIONS, Client, NewThing, RefusedError, State, Thing

THING = {"name": "lamp", "state": "lent", "addedAt": "2026-12-28T10:00:00Z", "tags": None, "from": "me", "new": 1}


def client(answer: httpx.Response, seen: list[httpx.Request]) -> Client:
    def handle(request: httpx.Request) -> httpx.Response:
        seen.append(request)
        return answer

    return Client("https://shelf.example", "secret", transport=httpx.MockTransport(handle))


def test_a_list_is_read_into_types_and_an_unknown_answer_field_is_no_error():
    seen: list[httpx.Request] = []
    with client(httpx.Response(200, json=[THING]), seen) as c:
        got = c.list_things(from_=date(2026, 12, 1), free=True, on_behalf_of="a@example.com")
    assert got == [Thing(name="lamp", state=State.LENT, added_at=datetime(2026, 12, 28, 10, tzinfo=UTC), tags=None, from_="me")]
    assert str(seen[0].url) == "https://shelf.example/things?from=2026-12-01&free=true"
    assert seen[0].headers["X-On-Behalf-Of"] == "a@example.com"
    assert seen[0].headers["Authorization"] == "Bearer secret"


def test_a_body_goes_out_with_the_names_of_the_contract_and_refuses_an_unknown_field():
    seen: list[httpx.Request] = []
    client(httpx.Response(201, json=THING), seen).add_thing(NewThing(name="lamp"))
    assert json.loads(seen[0].content) == {"name": "lamp"}
    with pytest.raises(ValidationError):
        NewThing.model_validate({"name": "lamp", "colour": "red"})
    with pytest.raises(ValidationError):
        NewThing(name="x" * 41)


def test_a_refusal_carries_its_reason_and_a_strange_one_its_text():
    with pytest.raises(RefusedError) as e:
        client(httpx.Response(404, json={"error": "no such thing"}), []).remove_thing("x")
    assert e.value.status == 404 and e.value.problem is not None and e.value.problem.error == "no such thing"
    with pytest.raises(RefusedError) as e:
        client(httpx.Response(502, text="<html>"), []).remove_thing("x")
    assert e.value.problem is None and e.value.text == "<html>"
    with pytest.raises(RefusedError):
        client(httpx.Response(302, headers={"Location": "https://elsewhere.example"}), []).remove_thing("x")


def test_a_name_never_leaves_its_part_of_the_path():
    seen: list[httpx.Request] = []
    client(httpx.Response(204), seen).remove_thing("a/../b?c")
    assert seen[0].url.raw_path == b"/things/a%2F..%2Fb%3Fc"
    for bad in ("", ".", ".."):
        with pytest.raises(ValueError):
            client(httpx.Response(204), []).remove_thing(bad)


def test_the_token_goes_only_over_https_or_to_this_machine():
    for bad in ("http://shelf.example", "ftp://localhost", "shelf.example"):
        with pytest.raises(ValueError):
            Client(bad, "secret")
    Client("http://127.0.0.1:8081", "secret").close()
    with pytest.raises(ValueError):
        Client("https://shelf.example", "")


def test_the_catalog_says_what_each_operation_does():
    assert {k: v.effect for k, v in OPERATIONS.items()} == {"listThings": "read", "addThing": "change", "removeThing": "end", "getLabel": "read"}
    assert client(httpx.Response(200, text="Lamp"), []).get_label("lamp") == "Lamp"
