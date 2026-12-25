export const complexManifest = {
  "version": 1,
  "routes": [
    {
      "method": "GET",
      "path": "/empty",
      "operationId": "getEmpty",
      "input": {
        "path": [],
        "query": [],
        "body": null
      },
      "response": {
        "status": 204,
        "body": null
      }
    },
    {
      "method": "POST",
      "path": "/users",
      "operationId": "createUser",
      "input": {
        "path": [],
        "query": [],
        "body": {
          "name": "draft",
          "schema": {
            "kind": "object",
            "fields": [
              {
                "name": "email",
                "optional": true,
                "schema": {
                  "kind": "nullable",
                  "schema": {
                    "kind": "string"
                  }
                }
              },
              {
                "name": "name",
                "optional": false,
                "schema": {
                  "kind": "string"
                }
              }
            ]
          }
        }
      },
      "response": {
        "status": 201,
        "body": {
          "kind": "object",
          "fields": [
            {
              "name": "id",
              "optional": false,
              "schema": {
                "kind": "integer",
                "format": "uint32"
              }
            },
            {
              "name": "name",
              "optional": false,
              "schema": {
                "kind": "string"
              }
            }
          ]
        }
      }
    },
    {
      "method": "DELETE",
      "path": "/users/{id}",
      "operationId": "deleteUser",
      "input": {
        "path": [
          {
            "name": "id",
            "optional": false,
            "repeated": false,
            "schema": {
              "kind": "integer",
              "format": "uint32"
            }
          }
        ],
        "query": [],
        "body": null
      },
      "response": {
        "status": 204,
        "body": null
      }
    },
    {
      "method": "GET",
      "path": "/users/{id}",
      "operationId": "getUser",
      "input": {
        "path": [
          {
            "name": "id",
            "optional": false,
            "repeated": false,
            "schema": {
              "kind": "integer",
              "format": "uint32"
            }
          }
        ],
        "query": [
          {
            "name": "tags",
            "optional": true,
            "repeated": true,
            "schema": {
              "kind": "string"
            }
          },
          {
            "name": "verbose",
            "optional": true,
            "repeated": false,
            "schema": {
              "kind": "boolean"
            }
          }
        ],
        "body": null
      },
      "response": {
        "status": 200,
        "body": {
          "kind": "object",
          "fields": [
            {
              "name": "email",
              "optional": true,
              "schema": {
                "kind": "nullable",
                "schema": {
                  "kind": "string"
                }
              }
            },
            {
              "name": "id",
              "optional": false,
              "schema": {
                "kind": "integer",
                "format": "uint32"
              }
            },
            {
              "name": "metadata",
              "optional": false,
              "schema": {
                "kind": "map",
                "values": {
                  "kind": "string"
                }
              }
            },
            {
              "name": "name",
              "optional": false,
              "schema": {
                "kind": "string"
              }
            },
            {
              "name": "roles",
              "optional": false,
              "schema": {
                "kind": "array",
                "items": {
                  "kind": "enum",
                  "values": [
                    "Admin",
                    "Member"
                  ]
                }
              }
            },
            {
              "name": "status",
              "optional": false,
              "schema": {
                "kind": "union",
                "variants": [
                  {
                    "kind": "object",
                    "fields": [
                      {
                        "name": "kind",
                        "optional": false,
                        "schema": {
                          "kind": "enum",
                          "values": [
                            "active"
                          ]
                        }
                      },
                      {
                        "name": "since",
                        "optional": false,
                        "schema": {
                          "kind": "integer",
                          "format": "uint32"
                        }
                      }
                    ]
                  },
                  {
                    "kind": "object",
                    "fields": [
                      {
                        "name": "kind",
                        "optional": false,
                        "schema": {
                          "kind": "enum",
                          "values": [
                            "suspended"
                          ]
                        }
                      },
                      {
                        "name": "reason",
                        "optional": true,
                        "schema": {
                          "kind": "nullable",
                          "schema": {
                            "kind": "string"
                          }
                        }
                      }
                    ]
                  }
                ]
              }
            }
          ]
        }
      }
    }
  ]
};
