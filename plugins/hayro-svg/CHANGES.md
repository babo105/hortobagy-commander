This is hayro-svg 0.10.0 by Laurenz Stampfl (https://github.com/LaurenzV/hayro, Apache-2.0 or MIT) with one
change, which makes scanned pages several times faster in the interpreter of the program:

- `src/image.rs`, `src/lib.rs`: a JPEG picture goes into the drawing as it is instead of being unpacked and packed
  again. Others are written without compression, and grey ones in grey.
