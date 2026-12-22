#!/bin/bash

for x in `ls *.tdml`
do
	xmllint --pretty 1 $x > $x.indent
	rm $x
	mv $x.indent $x
done
