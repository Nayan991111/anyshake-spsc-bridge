/* Host stub with the field layout of the firmware's gnss/utils.h types. */
#pragma once
#include <stdbool.h>
#include <stdint.h>
#define GNSS_SENTENCE_BUFFER_SIZE 96
typedef struct { float hdop; uint8_t satellites; } gnss_status_t;
typedef struct { float latitude; float longitude; float elevation; bool is_valid; } gnss_location_t;
